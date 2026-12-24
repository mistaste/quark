//! Private opt-in writer evaluation; the default encoder and reader stay unchanged.
use std::io::{self, Write};
use zlib_rs::{Deflate, DeflateFlush, Status};

const CHUNK: usize = 64 * 1024;

pub(super) struct Encoder<W: Write> {
    codec: Deflate,
    sink: W,
    buffer: Vec<u8>,
    failed: bool,
}

impl<W: Write> Encoder<W> {
    pub(super) fn new(sink: W, level: i32) -> Self {
        Self {
            codec: Deflate::new(level, false, 15),
            sink,
            buffer: vec![0; CHUNK],
            failed: false,
        }
    }

    fn check(&self) -> io::Result<()> {
        if self.failed {
            Err(io::Error::other("compression writer failed"))
        } else {
            Ok(())
        }
    }

    fn step(&mut self, input: &[u8], flush: DeflateFlush) -> io::Result<(Status, usize, usize)> {
        let before_in = self.codec.total_in();
        let before_out = self.codec.total_out();
        let status = self
            .codec
            .compress(input, &mut self.buffer, flush)
            .map_err(|error| io::Error::other(error.as_str()))?;
        let delta = |after: u64, before: u64| {
            after
                .checked_sub(before)
                .and_then(|count| usize::try_from(count).ok())
                .ok_or_else(|| io::Error::other("compression counter overflow"))
        };
        let used = delta(self.codec.total_in(), before_in)?;
        let produced = delta(self.codec.total_out(), before_out)?;
        if used > input.len() || produced > self.buffer.len() {
            return Err(io::Error::other("invalid compression count"));
        }
        self.sink.write_all(&self.buffer[..produced])?;
        Ok((status, used, produced))
    }

    fn write_input(&mut self, input: &[u8]) -> io::Result<usize> {
        self.check()?;
        let mut offset = 0;
        while offset < input.len() {
            let (status, used, produced) = self.step(&input[offset..], DeflateFlush::NoFlush)?;
            if status == Status::StreamEnd || (used == 0 && produced == 0) {
                return Err(io::Error::other("compression made no forward progress"));
            }
            offset += used;
        }
        Ok(offset)
    }

    // SyncFlush completes when the output buffer is no longer full. An
    // empty repeated flush can legitimately yield BufError with no output.
    fn flush_input(&mut self) -> io::Result<()> {
        self.check()?;
        loop {
            let (status, used, produced) = self.step(&[], DeflateFlush::SyncFlush)?;
            if used != 0 || status == Status::StreamEnd {
                return Err(io::Error::other(
                    "unexpected compression state during flush",
                ));
            }
            if produced < self.buffer.len() {
                return self.sink.flush();
            }
        }
    }

    pub(super) fn finish(mut self) -> io::Result<W> {
        self.check()?;
        loop {
            let (status, used, produced) = self.step(&[], DeflateFlush::Finish)?;
            if used != 0 {
                return Err(io::Error::other("invalid finish input count"));
            }
            if status == Status::StreamEnd {
                return Ok(self.sink);
            }
            if produced == 0 {
                return Err(io::Error::other("compression did not finish"));
            }
        }
    }
}

impl<W: Write> Write for Encoder<W> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let result = self.write_input(input);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = self.flush_input();
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    struct ShortSink(Vec<u8>);

    impl Write for ShortSink {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            let count = input.len().min(7);
            self.0.extend_from_slice(&input[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn flush_twice_and_finish_with_short_writes() {
        let first = vec![b'A'; 65_537];
        let second: Vec<u8> = (0..131_073).map(|n| ((n * 37) % 251) as u8).collect();
        for level in [1, 6] {
            let mut encoder = Encoder::new(ShortSink(Vec::new()), level);
            encoder.write_all(&first).unwrap();
            encoder.flush().unwrap();
            encoder.flush().unwrap();
            encoder.write_all(&second).unwrap();
            let compressed = encoder.finish().unwrap().0;
            let mut decoder = flate2::read::DeflateDecoder::new(compressed.as_slice());
            let mut result = Vec::new();
            decoder.read_to_end(&mut result).unwrap();
            assert_eq!(result, [first.as_slice(), second.as_slice()].concat());
        }
    }

    struct FailedSink {
        fail_write: bool,
        fail_flush: bool,
    }

    impl Write for FailedSink {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            if self.fail_write && !input.is_empty() {
                Err(io::Error::other("ordinary write error"))
            } else {
                Ok(input.len())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.fail_flush {
                Err(io::Error::other("ordinary flush error"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn finish_propagates_sink_write_error() {
        let mut encoder = Encoder::new(
            FailedSink {
                fail_write: true,
                fail_flush: false,
            },
            6,
        );
        encoder.write_all(b"short ordinary payload").unwrap();
        assert_eq!(
            encoder.finish().err().unwrap().to_string(),
            "ordinary write error"
        );
    }

    struct ZeroSink;

    impl Write for ZeroSink {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Ok(0)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn ordinary_write_zero_at_finish_is_an_error() {
        let encoder = Encoder::new(ZeroSink, 6);
        assert_eq!(
            encoder.finish().err().unwrap().kind(),
            io::ErrorKind::WriteZero
        );
    }

    #[test]
    fn in_stream_write_failure_poisons_writer() {
        // An ordinary deterministic 256 KiB buffer that produces compressed
        // output before finish. The sink reports an ordinary write failure.
        let mut state = 0x1357_2468u32;
        let data: Vec<_> = (0..256 * 1024)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        let mut encoder = Encoder::new(
            FailedSink {
                fail_write: true,
                fail_flush: false,
            },
            6,
        );
        assert_eq!(
            encoder.write_all(&data).unwrap_err().to_string(),
            "ordinary write error"
        );
        assert!(encoder.write_all(b"another ordinary payload").is_err());
        assert!(encoder.flush().is_err());
        assert!(encoder.finish().is_err());
    }

    #[test]
    fn explicit_flush_failure_poisons_writer() {
        let mut encoder = Encoder::new(
            FailedSink {
                fail_write: false,
                fail_flush: true,
            },
            6,
        );
        encoder.write_all(b"short ordinary payload").unwrap();
        assert_eq!(
            encoder.flush().unwrap_err().to_string(),
            "ordinary flush error"
        );
        assert!(encoder.write_all(b"another payload").is_err());
        assert!(encoder.finish().is_err());
    }
}
