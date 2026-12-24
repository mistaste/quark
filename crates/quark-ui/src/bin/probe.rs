//! Native layout/interaction probe only. It deliberately has no archive backend.
use quark_ui::{desktop, Backend, ErrorKind, OperationControl, Request, Response, UiError};
use std::sync::Arc;

struct Unconnected;
impl Backend for Unconnected {
    fn execute(&self, _: Request, _: &OperationControl) -> Result<Response, UiError> {
        Err(UiError::new(
            ErrorKind::Unsupported,
            "Development shell: archive engine is not connected",
        ))
    }
}

fn main() {
    if let Err(error) = desktop::run_probe(Arc::new(Unconnected)) {
        eprintln!("{error}");
        std::process::exit(2);
    }
}
