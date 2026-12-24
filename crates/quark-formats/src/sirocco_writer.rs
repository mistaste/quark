//! Bounded raw DEFLATE encoder for large Balanced and Experimental Fast ZIP members.
//! No implicit flush or finish on Drop; a failed staged archive must be discarded.
use sirocco::{
    deflate::{Encoder as Codec, Flush, Level, TABLES_LEN},
    Format,
};
use std::io::{self, Write};

const CHUNK: usize = 64 * 1024;
const ROLL: usize = 256 * 1024;

pub(super) struct Encoder<'a, W: Write> {
    codec: Codec<Vec<u16>>,
    sink: W,
    input: Vec<u8>,
    len: usize,
    output: Vec<u8>,
    accepted: u64,
    written: u64,
    calls: u64,
    appends: u64,
    failed: bool,
    control: &'a dyn Fn(u64) -> bool,
}

fn zeroed<T: Default + Clone>(size: usize) -> io::Result<Vec<T>> {
    let mut value = Vec::new();
    value.try_reserve_exact(size).map_err(io::Error::other)?;
    value.resize(size, T::default());
    Ok(value)
}

impl<'a, W: Write> Encoder<'a, W> {
    pub(super) fn new(sink: W, control: &'a dyn Fn(u64) -> bool) -> io::Result<Self> {
        Self::new_level(sink, control, Level::new(6))
    }
    pub(super) fn new_fast_experimental(
        sink: W,
        control: &'a dyn Fn(u64) -> bool,
    ) -> io::Result<Self> {
        Self::new_level(sink, control, Level::FASTEST)
    }
    fn new_level(sink: W, control: &'a dyn Fn(u64) -> bool, level: Level) -> io::Result<Self> {
        if !control(0) {
            return Err(io::Error::other("operation cancelled"));
        }
        Ok(Self {
            codec: Codec::with_tables(Format::Deflate, level, zeroed(TABLES_LEN)?),
            sink,
            input: zeroed(ROLL)?,
            len: 0,
            output: zeroed(CHUNK)?,
            accepted: 0,
            written: 0,
            calls: 0,
            appends: 0,
            failed: false,
            control,
        })
    }
    fn check(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("compression writer failed"));
        }
        if !(self.control)(0) {
            return Err(io::Error::other("operation cancelled"));
        }
        Ok(())
    }
    fn count_call(&mut self) -> io::Result<()> {
        self.calls = self
            .calls
            .checked_add(1)
            .ok_or_else(|| io::Error::other("compression call counter overflow"))?;
        // Each nonempty input append may require one codec call, even when a
        // regular reader returns short fragments. Bound additional calls for
        // draining output, moving history and terminal flushes separately.
        let limit = (self.accepted / 1024 + 4096)
            .checked_add(self.appends)
            .ok_or_else(|| io::Error::other("compression call budget overflow"))?;
        if self.calls > limit {
            return Err(io::Error::other("compression call budget exceeded"));
        }
        Ok(())
    }
    // The codec retains rolling input and unconsumed lookahead. The input
    // buffer is never altered except by append and its own make_room routine.
    fn step(&mut self, flush: Flush) -> io::Result<(bool, bool, usize, usize)> {
        self.check()?;
        self.count_call()?;
        let progress = self
            .codec
            .compress(&self.input[..self.len], &mut self.output, flush);
        let consumed = progress.consumed;
        let produced = progress.output.len();
        let done = progress.done;
        let full = progress.full;
        // This is a cancellation check only: BoundedReader advances source
        // progress, and the outer transfer loop retains its existing accounting.
        if !(self.control)(0) {
            return Err(io::Error::other("operation cancelled"));
        }
        let limit = self
            .accepted
            .checked_mul(2)
            .and_then(|n| n.checked_add(1024 * 1024))
            .ok_or_else(|| io::Error::other("compression output bound overflow"))?;
        let next = self
            .written
            .checked_add(produced as u64)
            .ok_or_else(|| io::Error::other("compression output overflow"))?;
        if self.codec.total_in() > self.accepted || self.codec.total_out() != next || next > limit {
            return Err(io::Error::other("invalid compression accounting"));
        }
        self.sink.write_all(progress.output)?;
        self.written = next;
        self.check()?;
        Ok((done, full, consumed, produced))
    }
    fn input_write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.check()?;
        // Limit each Write to at most CHUNK; rawzip's Write wrapper advances
        // CRC and descriptor size by accepted bytes, transfer uses write_all.
        let want = input.len().min(CHUNK);
        let mut offset = 0;
        while offset < want {
            self.check()?;
            if self.input.len() - self.len < want - offset {
                self.count_call()?;
                let dropped = self.codec.make_room(&mut self.input[..self.len]);
                self.check()?;
                self.len = self
                    .len
                    .checked_sub(dropped)
                    .ok_or_else(|| io::Error::other("invalid compression history"))?;
            }
            let count = (want - offset).min(self.input.len() - self.len);
            if count == 0 {
                return Err(io::Error::other("compression history made no room"));
            }
            self.input[self.len..self.len + count].copy_from_slice(&input[offset..offset + count]);
            self.len += count;
            offset += count;
            self.accepted = self
                .accepted
                .checked_add(count as u64)
                .ok_or_else(|| io::Error::other("compression input overflow"))?;
            self.appends = self
                .appends
                .checked_add(1)
                .ok_or_else(|| io::Error::other("compression append counter overflow"))?;
            loop {
                let (done, full, used, written) = self.step(Flush::None)?;
                if done {
                    return Err(io::Error::other("premature compression end"));
                }
                if !full {
                    break;
                }
                if used == 0 && written == 0 {
                    return Err(io::Error::other("compression made no progress"));
                }
            }
        }
        Ok(want)
    }
    fn sync_flush(&mut self) -> io::Result<()> {
        // rawzip::ZipDataWriter::finish flushes its wrapped writer before
        // returning the descriptor. Implement real Sync flush semantics,
        // retaining the 32 KiB history; the final Finish is separate.
        loop {
            let (done, full, used, written) = self.step(Flush::Sync)?;
            if done {
                return Err(io::Error::other("unexpected compression end during flush"));
            }
            if !full {
                self.check()?;
                self.sink.flush()?;
                self.check()?;
                return Ok(());
            }
            if used == 0 && written == 0 {
                return Err(io::Error::other("compression sync stalled"));
            }
        }
    }
    pub(super) fn finish(mut self) -> io::Result<W> {
        self.check()?;
        loop {
            let (done, _, used, written) = self.step(Flush::Finish)?;
            if done {
                if self.codec.total_in() != self.accepted || self.codec.total_out() != self.written
                {
                    return Err(io::Error::other("compression finish count mismatch"));
                }
                self.check()?;
                self.sink.flush()?;
                self.check()?;
                return Ok(self.sink);
            }
            if used == 0 && written == 0 {
                return Err(io::Error::other("compression did not finish"));
            }
        }
    }
}

impl<W: Write> Write for Encoder<'_, W> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let result = self.input_write(input);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
    fn flush(&mut self) -> io::Result<()> {
        let result = self.sync_flush();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Decompress, FlushDecompress, Status};
    use std::cell::Cell;

    struct ShortSink(Vec<u8>);
    impl Write for ShortSink {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            let n = input.len().min(7);
            self.0.extend_from_slice(&input[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn assert_raw(raw: &[u8], expected: &[u8]) {
        let mut d = Decompress::new(false);
        let mut result = vec![0; expected.len() + 1];
        assert_eq!(
            d.decompress(raw, &mut result, FlushDecompress::Finish)
                .unwrap(),
            Status::StreamEnd
        );
        assert_eq!(d.total_in(), raw.len() as u64);
        assert_eq!(d.total_out(), expected.len() as u64);
        assert_eq!(&result[..expected.len()], expected);
    }
    #[test]
    fn short_sink_sync_twice_finish_retains_history() {
        let first: Vec<_> = (0..65_537).map(|n| ((n * 37) % 251) as u8).collect();
        let later: Vec<_> = (0..512_003).map(|n| ((n * 13) % 253) as u8).collect();
        let mut e = Encoder::new(ShortSink(Vec::new()), &|_| true).unwrap();
        e.write_all(&first).unwrap();
        e.flush().unwrap();
        e.flush().unwrap();
        e.write_all(&later).unwrap();
        let out = e.finish().unwrap().0;
        assert_raw(&out, &[first, later].concat());
    }
    #[test]
    fn experimental_fast_short_sink_and_terminal_cancel() {
        let bytes: Vec<_> = (0..131_073).map(|n| ((n * 37) % 251) as u8).collect();
        let mut e = Encoder::new_fast_experimental(ShortSink(Vec::new()), &|_| true).unwrap();
        e.write_all(&bytes[..65_537]).unwrap();
        e.flush().unwrap();
        e.write_all(&bytes[65_537..]).unwrap();
        assert_raw(&e.finish().unwrap().0, &bytes);
        let allowed = Cell::new(true);
        let check = |_| allowed.get();
        let mut e = Encoder::new_fast_experimental(Vec::new(), &check).unwrap();
        e.write_all(&bytes).unwrap();
        allowed.set(false);
        assert!(e.finish().is_err());
    }
    struct FailingSink(bool);
    impl Write for FailingSink {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            if self.0 && !input.is_empty() {
                return Err(io::Error::other("sink write failed"));
            }
            Ok(input.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            if !self.0 {
                return Err(io::Error::other("sink flush failed"));
            }
            Ok(())
        }
    }
    #[test]
    fn sticky_write_and_flush_error() {
        for fail_write in [true, false] {
            let mut e = Encoder::new(FailingSink(fail_write), &|_| true).unwrap();
            let result = e.write_all(&vec![7; 65_537]);
            if result.is_ok() {
                assert!(e.flush().is_err());
            }
            assert!(e.write_all(b"more").is_err());
            assert!(e.finish().is_err());
        }
    }
    #[test]
    fn cancelled_before_and_during_terminal_steps() {
        let allowed = Cell::new(true);
        let check = |_| allowed.get();
        let mut e = Encoder::new(Vec::new(), &check).unwrap();
        e.write_all(&vec![11; 65_537]).unwrap();
        allowed.set(false);
        assert!(e.flush().is_err());
        assert!(e.finish().is_err());
        assert!(Encoder::new(Vec::new(), &check).is_err());
        let left = Cell::new(usize::MAX);
        let limited = |_: u64| {
            let n = left.get();
            left.set(n.saturating_sub(1));
            n > 0
        };
        let mut e = Encoder::new(Vec::new(), &limited).unwrap();
        e.write_all(&vec![13; 65_537]).unwrap();
        e.flush().unwrap();
        left.set(2);
        assert!(e.finish().is_err());
    }
}
