use super::*;
use quark_formats::{PreparedSmallEntry, SmallEntryPreparer, SMALL_PARALLEL_MAX};
use std::{
    sync::mpsc::{sync_channel, Receiver, SyncSender},
    thread,
};

const MAX_WORKERS: usize = 4;

struct Prepared {
    file: File,
    encoded: PreparedSmallEntry,
}
fn eligible(s: &Source) -> bool {
    s.meta.is_file() && s.meta.len() <= SMALL_PARALLEL_MAX
}

fn prepare(s: &Source, control: &Control, encoder: &mut SmallEntryPreparer) -> Result<Prepared> {
    control.check()?;
    let member = control.begin_member(s.name.as_bytes(), Some(s.meta.len()));
    let mut file = open_regular(s)?;
    let mut bounded = BoundedReader {
        source: &mut file,
        control,
        remaining: s.meta.len(),
        member: Some(&member),
    };
    let encoded = encoder
        .prepare(&mut bounded, s.meta.len(), &|_| control.ready())
        .map_err(err)?;
    if bounded.remaining != 0 {
        return Err(err("Input size changed"));
    }
    if !same_file(&s.meta, &file.metadata().map_err(err)?) {
        return Err(err("Input changed during compression"));
    }
    Ok(Prepared { file, encoded })
}

fn write_serial<W: Write>(
    writer: &mut ArchiveWriter<W>,
    s: &Source,
    control: &Control,
) -> Result<()> {
    control.check()?;
    if s.meta.is_dir() {
        let fresh = fs::symlink_metadata(&s.path).map_err(err)?;
        reject_link(&fresh)?;
        if !fresh.is_dir() {
            return Err(err("Input directory changed"));
        }
        writer.add_directory(&s.name).map_err(err)?;
    } else {
        let member = control.begin_member(s.name.as_bytes(), Some(s.meta.len()));
        let mut file = open_regular(s)?;
        let mut bounded = BoundedReader {
            source: &mut file,
            control,
            remaining: s.meta.len(),
            member: Some(&member),
        };
        let n = writer
            .add_entry(
                &s.name,
                WriteMethod::Deflate.for_source_size(s.meta.len()),
                &mut bounded,
                &|_| control.ready(),
            )
            .map_err(err)?;
        if bounded.remaining != 0 || n != s.meta.len() {
            return Err(err("Input size changed"));
        }
        if !same_file(&s.meta, &file.metadata().map_err(err)?) {
            return Err(err("Input changed during compression"));
        }
        member.finish();
    }
    Ok(())
}

fn write_parallel<W: Write>(
    writer: &mut ArchiveWriter<W>,
    sources: &[Source],
    control: &Control,
    count: usize,
    prepare_job: &(impl Fn(&Source, &Control, &mut SmallEntryPreparer) -> Result<Prepared> + Sync),
) -> Result<()> {
    let count = count.clamp(1, MAX_WORKERS);
    // Do not start workers for archives without adjacent eligible entries.
    if count < 2
        || !sources
            .windows(2)
            .any(|p| eligible(&p[0]) && eligible(&p[1]))
    {
        for s in sources {
            write_serial(writer, s, control)?;
        }
        return Ok(());
    }
    thread::scope(|scope| {
        let mut tasks: Vec<SyncSender<&Source>> = Vec::new();
        let mut output: Vec<Receiver<Result<Prepared>>> = Vec::new();
        let mut handles = Vec::new();
        let mut spawn_error = None;
        for _ in 0..count {
            let (tx, rx) = sync_channel::<&Source>(0);
            let (result_tx, result_rx) = sync_channel(1);
            match thread::Builder::new().spawn_scoped(scope, move || {
                let mut encoder = SmallEntryPreparer::new();
                while let Ok(source) = rx.recv() {
                    let result = prepare_job(source, control, &mut encoder);
                    if result_tx.send(result).is_err() {
                        break;
                    }
                }
            }) {
                Ok(handle) => {
                    tasks.push(tx);
                    output.push(result_rx);
                    handles.push(handle);
                }
                Err(error) => {
                    spawn_error = Some(err(error));
                    break;
                }
            }
        }
        let result = if let Some(error) = spawn_error {
            Err(error)
        } else {
            (|| {
                let mut index = 0;
                while index < sources.len() {
                    control.check()?;
                    let n = sources[index..]
                        .iter()
                        .take(count)
                        .take_while(|s| eligible(s))
                        .count();
                    if n < 2 {
                        write_serial(writer, &sources[index], control)?;
                        index += 1;
                        continue;
                    }
                    // At most one task per worker and one result per worker.
                    // Do not open any later batch until this batch has emitted.
                    let mut dispatched = 0;
                    for k in 0..n {
                        if tasks[k].send(&sources[index + k]).is_err() {
                            break;
                        }
                        dispatched += 1;
                    }
                    for k in 0..dispatched {
                        let prepared = output[k]
                            .recv()
                            .map_err(|_| err("Parallel worker stopped"))??;
                        control.check()?;
                        let s = &sources[index + k];
                        if !same_file(&s.meta, &prepared.file.metadata().map_err(err)?) {
                            return Err(err("Input changed before archive write"));
                        }
                        let n = writer
                            .add_prepared_small(&s.name, prepared.encoded, &|_| control.ready())
                            .map_err(err)?;
                        if n != s.meta.len() {
                            return Err(err("Input size changed"));
                        }
                        // Keep the original handle live through emission.
                        if !same_file(&s.meta, &prepared.file.metadata().map_err(err)?) {
                            return Err(err("Input changed during archive write"));
                        }
                        control.processed_file();
                    }
                    if dispatched != n {
                        return Err(err("Parallel worker stopped"));
                    }
                    index += n;
                }
                Ok(())
            })()
        };
        if result.is_err() {
            control.stop_paused_siblings();
        }
        drop(tasks);
        drop(output);
        let mut panic = false;
        for handle in handles {
            panic |= handle.join().is_err();
        }
        if panic && result.is_ok() {
            return Err(err("Parallel worker stopped"));
        }
        result
    })
}

/// Explicit parallel Balanced creation. Overlapping file observations and
/// resource usage differ from ordinary sequential creation, which is unchanged.
pub fn create_zip_parallel(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
) -> Result<CreateResult> {
    let count = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS);
    create_zip_parallel_with(inputs, destination, control, count, &prepare)
}
fn create_zip_parallel_with(
    inputs: &[PathBuf],
    destination: &Path,
    control: &Control,
    count: usize,
    prepare_job: &(impl Fn(&Source, &Control, &mut SmallEntryPreparer) -> Result<Prepared> + Sync),
) -> Result<CreateResult> {
    control.check()?;
    let output = std::path::absolute(destination).map_err(err)?;
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err(err("Output already exists; choose a new file name")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(err(e)),
    }
    let sources = collect_sources(inputs, control)?;
    let source_bytes = sources
        .iter()
        .filter(|s| s.meta.is_file())
        .map(|s| s.meta.len())
        .sum();
    if control.observer.is_some() {
        control.note_plan(
            sources.iter().filter(|s| s.meta.is_file()).count(),
            Some(source_bytes),
        );
    }
    let publication = quark_core::publish_new_file(&output, control.cancellation(), |file| {
        let write = || -> Result<()> {
            let mut writer = ArchiveWriter::new(BufWriter::with_capacity(128 * 1024, file));
            write_parallel(&mut writer, &sources, control, count, prepare_job)?;
            writer.finish().map_err(err)?;
            control.check()?;
            Ok(())
        };
        write().map_err(|e| e.to_string())
    })
    .map_err(err)?;
    Ok(CreateResult {
        destination: publication.destination,
        entries: sources.len(),
        source_bytes,
        cleanup_warning: publication.cleanup_warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Barrier,
    };
    use std::time::Duration;
    fn fixture(root: &Path) -> PathBuf {
        let input = root.join("input");
        fs::create_dir(&input).unwrap();
        for (i, size) in [0, 1, 4096, 65535, 65536, 65537, 2048, 1024]
            .into_iter()
            .enumerate()
        {
            let bytes = (0..size)
                .map(|j| ((j * 17 + i * 31) % 251) as u8)
                .collect::<Vec<_>>();
            fs::write(input.join(format!("{i:02}.bin")), bytes).unwrap();
        }
        input
    }
    #[test]
    fn parallel_matches_ordinary_and_rejects_existing_and_cancelled() {
        let t = tempfile::tempdir().unwrap();
        let input = fixture(t.path());
        let ordinary = t.path().join("ordinary.zip");
        let parallel = t.path().join("parallel.zip");
        create_zip(
            std::slice::from_ref(&input),
            &ordinary,
            WriteMethod::Deflate,
            &Control::default(),
        )
        .unwrap();
        create_zip_parallel_with(
            std::slice::from_ref(&input),
            &parallel,
            &Control::default(),
            4,
            &prepare,
        )
        .unwrap();
        assert_eq!(fs::read(&ordinary).unwrap(), fs::read(&parallel).unwrap());
        assert!(
            create_zip_parallel(std::slice::from_ref(&input), &parallel, &Control::default())
                .is_err()
        );
        assert_eq!(fs::read(&ordinary).unwrap(), fs::read(&parallel).unwrap());
        let cancelled = Control::default();
        cancelled.cancel();
        let dest = t.path().join("cancel.zip");
        assert!(create_zip_parallel(std::slice::from_ref(&input), &dest, &cancelled).is_err());
        assert!(!dest.exists());
        let duplicate = t.path().join("dup.zip");
        assert!(
            create_zip_parallel(&[input.clone(), input], &duplicate, &Control::default()).is_err()
        );
        assert!(!duplicate.exists());
    }
    struct Active<'a>(&'a AtomicUsize);
    impl Drop for Active<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    #[test]
    fn slow_earliest_failure_reports_ordinal_and_joins_all() {
        let t = tempfile::tempdir().unwrap();
        let input = fixture(t.path());
        let target = t.path().join("failure.zip");
        let rendezvous = Barrier::new(2);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let work = |s: &Source, c: &Control, e: &mut SmallEntryPreparer| {
            let n = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(n, Ordering::SeqCst);
            let _guard = Active(&active);
            let r = if s.name.ends_with("00.bin") {
                rendezvous.wait();
                thread::sleep(Duration::from_millis(10));
                Err(err("first ordinal"))
            } else if s.name.ends_with("01.bin") {
                rendezvous.wait();
                Err(err("later ordinal"))
            } else {
                prepare(s, c, e)
            };
            completed.fetch_add(1, Ordering::SeqCst);
            r
        };
        let error =
            create_zip_parallel_with(&[input], &target, &Control::default(), 4, &work).unwrap_err();
        assert!(error.to_string().contains("first ordinal"), "{error}");
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(completed.load(Ordering::SeqCst), 4);
        assert!((2..=4).contains(&peak.load(Ordering::SeqCst)));
        assert!(!target.exists());
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
    }
    #[test]
    fn ordered_parallel_error_releases_paused_sibling_without_user_cancel() {
        let t = tempfile::tempdir().unwrap();
        let input = fixture(t.path());
        let target = t.path().join("paused-first-failure.zip");
        let pause = Arc::new((
            AtomicBool::new(false),
            Mutex::new(()),
            std::sync::Condvar::new(),
        ));
        let control = Control::from_pause_flags(Arc::new(AtomicBool::new(false)), pause.clone());
        let rendezvous = Barrier::new(2);
        let sibling_released = AtomicBool::new(false);
        let work = |s: &Source, c: &Control, e: &mut SmallEntryPreparer| {
            if s.name.ends_with("00.bin") {
                {
                    let _guard = pause.1.lock().unwrap();
                    pause.0.store(true, Ordering::Release);
                }
                rendezvous.wait();
                Err(err("first paused ordinal"))
            } else if s.name.ends_with("01.bin") {
                rendezvous.wait();
                let reached = c.ready();
                sibling_released.store(!reached, Ordering::Release);
                Err(err("later sibling"))
            } else {
                prepare(s, c, e)
            }
        };
        // A bounded watchdog prevents a regression from hanging the suite.
        // The normal path returns before it expires and never cancels.
        let (done, finished) = std::sync::mpsc::channel();
        thread::scope(|scope| {
            let watch = &control;
            scope.spawn(move || {
                if finished.recv_timeout(Duration::from_secs(3)).is_err() {
                    watch.cancel();
                }
            });
            let error =
                create_zip_parallel_with(&[input], &target, &control, 2, &work).unwrap_err();
            done.send(()).unwrap();
            assert!(
                error.to_string().contains("first paused ordinal"),
                "{error}"
            );
        });
        assert!(!control.cancelled());
        assert!(sibling_released.load(Ordering::Acquire));
        assert!(!target.exists());
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
    }

    #[test]
    fn cancellation_after_worker_preparation_cannot_publish() {
        let t = tempfile::tempdir().unwrap();
        let input = fixture(t.path());
        let target = t.path().join("cancelled.zip");
        let control = Control::default();
        let work = |s: &Source, c: &Control, e: &mut SmallEntryPreparer| {
            let result = prepare(s, c, e);
            if s.name.ends_with("02.bin") && result.is_ok() {
                c.cancel();
            }
            result
        };
        assert!(create_zip_parallel_with(&[input], &target, &control, 4, &work).is_err());
        assert!(!target.exists());
        assert!(control.bytes() > 0);
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    #[test]
    fn source_change_after_planning_prevents_publication() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        fs::create_dir(&input).unwrap();
        fs::write(input.join("a.txt"), b"a").unwrap();
        fs::write(input.join("b.txt"), b"b").unwrap();
        let target = temp.path().join("new.zip");
        let work = |s: &Source, c: &Control, e: &mut SmallEntryPreparer| {
            if s.name.ends_with("a.txt") {
                fs::write(&s.path, b"changed").map_err(err)?;
            }
            prepare(s, c, e)
        };
        let error =
            create_zip_parallel_with(&[input], &target, &Control::default(), 4, &work).unwrap_err();
        assert!(error.to_string().contains("Input changed"), "{error}");
        assert!(!target.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn held_change_before_emission_prevents_publication() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        fs::create_dir(&input).unwrap();
        fs::write(input.join("a.txt"), b"a").unwrap();
        fs::write(input.join("b.txt"), b"b").unwrap();
        let target = temp.path().join("new.zip");
        let work = |s: &Source, c: &Control, e: &mut SmallEntryPreparer| {
            let result = prepare(s, c, e)?;
            if s.name.ends_with("a.txt") {
                fs::write(&s.path, b"changed").map_err(err)?;
            }
            Ok(result)
        };
        let error =
            create_zip_parallel_with(&[input], &target, &Control::default(), 4, &work).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Input changed before archive write"),
            "{error}"
        );
        assert!(!target.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}

#[cfg(test)]
mod panic_tests {
    use super::*;
    #[test]
    fn worker_panic_aborts_publication_and_releases_handles() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        fs::create_dir(&input).unwrap();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            fs::write(input.join(name), b"ordinary data").unwrap();
        }
        let target = temp.path().join("new.zip");
        let done = std::sync::atomic::AtomicUsize::new(0);
        let work = |s: &Source, c: &Control, e: &mut SmallEntryPreparer| {
            if s.name.ends_with("b.txt") {
                panic!("synthetic worker failure");
            }
            let result = prepare(s, c, e);
            done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            result
        };
        assert!(create_zip_parallel_with(
            std::slice::from_ref(&input),
            &target,
            &Control::default(),
            4,
            &work
        )
        .is_err());
        assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert!(!target.exists());
        fs::write(input.join("a.txt"), b"can write after joined worker").unwrap();
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }
}
