//! Bounded informational size observations for direct, user-selected inputs.
//! No enumeration, archive creation authority, or filesystem I/O belongs here.
#[cfg(any(feature = "desktop", test))]
use crate::OperationControl;
use crate::{ErrorKind, UiError};
use std::path::{Path, PathBuf};

pub const INPUT_SIZE_PATH_LIMIT: usize = 64;
pub const INPUT_SIZE_SINGLE_PATH_BYTES: usize = 8192;
pub const INPUT_SIZE_PATH_BYTES: usize = 128 * 1024;
#[cfg(any(feature = "desktop", test))]
pub(crate) const INPUT_SIZE_CANDIDATE_LIMIT: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectedInputSize {
    pub path: PathBuf,
    /// The size observed from a verified ordinary file, not a creation promise.
    pub bytes: Option<u64>,
}

fn path_weight(path: &Path) -> Option<usize> {
    let bytes = path.as_os_str().as_encoded_bytes();
    (path.is_absolute() && !bytes.contains(&0) && bytes.len() <= INPUT_SIZE_SINGLE_PATH_BYTES)
        .then_some(bytes.len())
}

/// Reject out-of-budget requests at the actual backend boundary.
pub fn validate_input_size_paths(paths: &[PathBuf]) -> Result<(), UiError> {
    if paths.len() > INPUT_SIZE_PATH_LIMIT {
        return Err(UiError::new(
            ErrorKind::Invalid,
            "Too many selected paths for size preview",
        ));
    }
    let mut total = 0usize;
    for (index, path) in paths.iter().enumerate() {
        let Some(weight) = path_weight(path) else {
            return Err(UiError::new(
                ErrorKind::Invalid,
                "Invalid selected path for size preview",
            ));
        };
        if paths[..index].contains(path) {
            return Err(UiError::new(
                ErrorKind::Invalid,
                "Duplicate selected path for size preview",
            ));
        }
        total = total
            .checked_add(weight)
            .ok_or_else(|| UiError::new(ErrorKind::Invalid, "Size-preview path budget exceeded"))?;
        if total > INPUT_SIZE_PATH_BYTES {
            return Err(UiError::new(
                ErrorKind::Invalid,
                "Size-preview path budget exceeded",
            ));
        }
    }
    Ok(())
}

/// Limit the preview only; the real selected input list is never truncated.
#[cfg(any(feature = "desktop", test))]
fn bounded_paths<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> Vec<PathBuf> {
    let mut selected = Vec::new();
    let mut total = 0usize;
    for path in paths.take(INPUT_SIZE_CANDIDATE_LIMIT) {
        if selected.len() == INPUT_SIZE_PATH_LIMIT {
            break;
        }
        let Some(weight) = path_weight(path) else {
            continue;
        };
        let Some(next) = total.checked_add(weight) else {
            continue;
        };
        if next > INPUT_SIZE_PATH_BYTES || selected.contains(path) {
            continue;
        }
        selected.push(path.clone());
        total = next;
    }
    selected
}

#[cfg(any(feature = "desktop", test))]
pub(crate) struct InputSizeJob {
    pub generation: u64,
    pub paths: Vec<PathBuf>,
    pub control: OperationControl,
}

/// At most one worker per UI state, including a cancelled worker that is still
/// waiting for an ordinary OS metadata operation. Only the newest exact list
/// may publish a result; a slow old request never fans out more workers.
#[cfg(any(feature = "desktop", test))]
pub(crate) struct InputSizeState {
    generation: Option<u64>,
    requested: Option<u64>,
    desired: Vec<PathBuf>,
    values: Vec<SelectedInputSize>,
    active: Option<(u64, OperationControl)>,
}

#[cfg(any(feature = "desktop", test))]
impl Default for InputSizeState {
    fn default() -> Self {
        Self {
            generation: Some(0),
            requested: None,
            desired: Vec::new(),
            values: Vec::new(),
            active: None,
        }
    }
}

#[cfg(any(feature = "desktop", test))]
impl InputSizeState {
    pub fn refresh<'a>(&mut self, paths: impl Iterator<Item = &'a PathBuf>) {
        if let Some((_, control)) = &self.active {
            control.cancel();
        }
        self.generation = self.generation.and_then(|n| n.checked_add(1));
        self.values.clear();
        self.desired = if self.generation.is_some() {
            bounded_paths(paths)
        } else {
            Vec::new()
        };
    }

    pub fn next(&mut self) -> Option<InputSizeJob> {
        let generation = self.generation?;
        if self.active.is_some() || self.requested == Some(generation) || self.desired.is_empty() {
            return None;
        }
        let control = OperationControl::default();
        self.active = Some((generation, control.clone()));
        self.requested = Some(generation);
        Some(InputSizeJob {
            generation,
            paths: self.desired.clone(),
            control,
        })
    }

    pub fn finish(&mut self, generation: u64, response: Result<Vec<SelectedInputSize>, UiError>) {
        if self.active.as_ref().is_none_or(|(id, _)| *id != generation) {
            return;
        }
        let (_, control) = self.active.take().expect("matching input-size job");
        if control.is_cancelled() || self.generation != Some(generation) {
            return;
        }
        if let Ok(values) = response {
            if values.len() == self.desired.len()
                && values
                    .iter()
                    .zip(&self.desired)
                    .all(|(value, path)| &value.path == path)
            {
                self.values = values;
            }
        }
    }

    pub fn size(&self, path: &Path) -> Option<u64> {
        self.values
            .iter()
            .find(|value| value.path == path)
            .and_then(|value| value.bytes)
    }

    pub fn total<'a>(&self, included: impl Iterator<Item = &'a PathBuf>) -> Option<u64> {
        let mut found = false;
        let mut total = 0u64;
        for path in included {
            found = true;
            total = total.checked_add(self.size(path)?)?;
        }
        found.then_some(total)
    }
}

#[cfg(any(feature = "desktop", test))]
impl Drop for InputSizeState {
    fn drop(&mut self) {
        if let Some((_, control)) = &self.active {
            control.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(n: usize) -> PathBuf {
        std::env::temp_dir().join(format!("ordinary-size-{n}.txt"))
    }
    fn observation(path: PathBuf, bytes: Option<u64>) -> SelectedInputSize {
        SelectedInputSize { path, bytes }
    }

    #[test]
    fn stale_inflight_result_never_publishes_or_spawns_a_second_worker() {
        let a = path(1);
        let b = path(2);
        let mut state = InputSizeState::default();
        state.refresh([&a].into_iter());
        let old = state.next().unwrap();
        state.refresh([&b].into_iter());
        assert!(old.control.is_cancelled());
        assert!(state.next().is_none());
        state.finish(old.generation, Ok(vec![observation(a.clone(), Some(10))]));
        assert_eq!(state.size(&a), None);
        let new = state.next().unwrap();
        state.finish(old.generation, Ok(vec![observation(a.clone(), Some(10))]));
        assert!(state.next().is_none());
        state.finish(new.generation, Ok(vec![observation(b.clone(), Some(20))]));
        assert_eq!(state.size(&b), Some(20));
        assert!(state.next().is_none());
    }

    #[test]
    fn response_path_order_and_unknown_sizes_are_strict() {
        let a = path(1);
        let b = path(2);
        let mut state = InputSizeState::default();
        state.refresh([&a, &b].into_iter());
        let job = state.next().unwrap();
        state.finish(
            job.generation,
            Ok(vec![
                observation(b.clone(), Some(2)),
                observation(a.clone(), Some(1)),
            ]),
        );
        assert_eq!(state.size(&a), None);
        state.refresh([&a, &b].into_iter());
        let job = state.next().unwrap();
        state.finish(
            job.generation,
            Ok(vec![
                observation(a.clone(), Some(0)),
                observation(b.clone(), None),
            ]),
        );
        assert_eq!(state.size(&a), Some(0));
        assert_eq!(state.total([&a].into_iter()), Some(0));
        assert_eq!(state.total([&a, &b].into_iter()), None);
        assert_eq!(state.total([].into_iter()), None);
        state.refresh(std::iter::empty());
        assert_eq!(state.size(&a), None);
        assert!(state.next().is_none());
    }

    #[test]
    fn preview_budget_never_changes_the_real_selected_list() {
        let paths: Vec<_> = (0..INPUT_SIZE_PATH_LIMIT + 3).map(path).collect();
        assert!(validate_input_size_paths(&paths).is_err());
        let mut state = InputSizeState::default();
        state.refresh(paths.iter());
        let job = state.next().unwrap();
        assert_eq!(job.paths.len(), INPUT_SIZE_PATH_LIMIT);
        assert_eq!(paths.len(), INPUT_SIZE_PATH_LIMIT + 3);
        assert!(validate_input_size_paths(&job.paths).is_ok());
        assert!(validate_input_size_paths(&[path(1), path(1)]).is_err());
        assert!(validate_input_size_paths(&[PathBuf::from("relative")]).is_err());
    }
}
