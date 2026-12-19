//! Task 2, step M3: the MODNet matting worker (`tools/modnet_worker.py`)
//! driven over protocol 1 by the same transport as XMem.
//!
//! These tests spawn the real script with the runner's Python. CI has no
//! ONNX Runtime and no MODNet weights, so they cover what can be proven
//! without either: the handshake, refusing weights that are not the promised
//! bytes, saying exactly what is missing instead of producing a matte,
//! cancel and shutdown, and the inference-size rule. Real inference is a
//! local probe (step M5), never claimed here.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use frameforge_bridge::{WorkerCommand, WorkerDirection, WorkerEvent, XmemWorker};

/// The SHA-256 of "abc" (FIPS 180-4).
const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
/// MODNet's published fp32 ONNX digest (the catalogue's).
const MODNET: &str = "07c308cf0fc7e6e8b2065a12ed7fc07e1de8febb7dc7839d7b7f15dd66584df9";

const WAIT: Duration = Duration::from_secs(60);

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("tools").join("modnet_worker.py")
}

fn temp_root(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("frameforge-r7-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("temporary root");
    root
}

fn spawn() -> XmemWorker {
    spawn_with(&["-u"])
}

/// Start the worker with extra interpreter flags before the script.
fn spawn_with(flags: &[&str]) -> XmemWorker {
    let script = script();
    let mut args = flags.to_vec();
    args.push(script.to_str().expect("a UTF-8 path"));
    XmemWorker::spawn(Path::new("python"), &args).expect("start the MODNet worker with the runner's Python")
}

fn propagate(root: &Path, model: &Path, sha256: &str) -> WorkerCommand {
    let frames = root.join("frames");
    std::fs::create_dir_all(&frames).expect("frames dir");
    WorkerCommand::Propagate {
        frames_dir: frames.display().to_string(),
        first_frame: 0,
        last_frame: 2,
        initial_mask: String::new(),
        output_dir: root.join("out").display().to_string(),
        width: 64,
        height: 36,
        model: model.display().to_string(),
        model_sha256: sha256.to_string(),
        direction: WorkerDirection::Forward,
    }
}

fn error_message(worker: &mut XmemWorker) -> String {
    match worker.recv_timeout(WAIT).expect("an event") {
        WorkerEvent::Error { message } => message,
        other => panic!("expected an error event, got {other:?} (stderr: {})", worker.stderr_tail()),
    }
}

#[test]
fn the_modnet_worker_handshakes_on_protocol_1_and_names_its_runtime() {
    let mut worker = spawn();
    let info = worker.handshake_timeout(WAIT).unwrap_or_else(|error| panic!("handshake: {error} (stderr: {})", worker.stderr_tail()));
    assert_eq!(info.protocol, 1);
    assert!(info.backend.starts_with("modnet:"), "the backend names MODNet: {}", info.backend);
    assert_eq!(info.torch, "none", "MODNet runs on ONNX Runtime, not PyTorch");
    worker.request_shutdown().expect("shutdown");
}

#[test]
fn weights_that_are_not_the_published_bytes_are_refused_before_anything_loads() {
    let root = temp_root("sha");
    let model = root.join("model.onnx");
    std::fs::write(&model, b"abc").expect("a stand-in model file");
    let mut worker = spawn();
    worker.handshake_timeout(WAIT).expect("handshake");
    worker.send(&propagate(&root, &model, MODNET)).expect("send propagate");
    let message = error_message(&mut worker);
    assert!(message.contains("SHA-256"), "the refusal names the digest check: {message}");
    assert!(!root.join("out").exists(), "nothing was written");

    // A missing file is refused the same way, and the worker stays usable.
    worker.send(&propagate(&root, &root.join("absent.onnx"), MODNET)).expect("send propagate");
    let message = error_message(&mut worker);
    assert!(message.contains("not found"), "{message}");
    worker.request_shutdown().expect("shutdown");
}

#[test]
fn without_onnx_runtime_the_worker_says_what_is_missing_and_writes_no_matte() {
    let root = temp_root("runtime");
    let model = root.join("model.onnx");
    std::fs::write(&model, b"abc").expect("a stand-in model file");
    // `-S` leaves site-packages out, so ONNX Runtime is absent whatever this
    // machine has installed: the precondition is explicit, not assumed.
    let mut worker = spawn_with(&["-S", "-u"]);
    let info = worker.handshake_timeout(WAIT).expect("handshake");
    assert!(info.backend.contains("onnxruntime-missing"), "the handshake says the runtime is missing: {}", info.backend);
    // The digest matches the file, so the worker gets as far as its runtime.
    worker.send(&propagate(&root, &model, ABC)).expect("send propagate");
    let message = error_message(&mut worker);
    assert!(message.contains("onnxruntime"), "the error names the missing runtime: {message}");
    assert!(!root.join("out").exists(), "no matte is invented");

    worker.send(&WorkerCommand::Cancel).expect("send cancel");
    assert_eq!(worker.recv_timeout(WAIT).expect("an event"), WorkerEvent::Cancelled);
    worker.request_shutdown().expect("shutdown");
}

#[test]
fn frames_are_resized_for_inference_the_way_the_published_export_expects() {
    // MODNet's reference ONNX demo: scale so the short side is 512 when the
    // frame is wholly smaller or wholly larger than 512, then round each side
    // down to a multiple of 32.
    let tools = script().parent().expect("tools").to_path_buf();
    let code = "import sys; sys.path.insert(0, sys.argv[1]); import modnet_worker as m; \
                print(';'.join('%dx%d' % m.inference_size(w, h) for w, h in [(1920, 1080), (480, 270), (640, 360), (1080, 1920), (100, 100)]))";
    let output = std::process::Command::new("python").args(["-c", code, tools.to_str().expect("UTF-8")]).output().expect("run Python");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "896x512;896x512;640x352;512x896;512x512");
}

#[test]
fn every_python_worker_reports_its_own_resident_memory_on_windows() {
    // The memory ceiling (RotoJobLimits::memory_ceiling_mb) is only as good as
    // the figure the worker reports. GetCurrentProcess returns the pseudo
    // handle -1; passed to GetProcessMemoryInfo without argtypes, ctypes
    // overflows on it and the worker silently reports no memory at all, so the
    // ceiling never fires. Found by the M5 probe.
    let tools = script().parent().expect("tools").to_path_buf();
    let code = "import sys; sys.path.insert(0, sys.argv[1]); import modnet_worker, cutie_worker, xmem_worker; \
                print(';'.join(repr(m.resident_mb()) for m in (modnet_worker, cutie_worker, xmem_worker)))";
    let output = std::process::Command::new("python").args(["-S", "-c", code, tools.to_str().expect("UTF-8")]).output().expect("run Python");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8_lossy(&output.stdout);
    let figures: Vec<f64> =
        text.trim().split(';').map(|figure| figure.parse().unwrap_or_else(|_| panic!("a worker reported {figure:?}, not a size"))).collect();
    assert_eq!(figures.len(), 3, "{text}");
    for figure in figures {
        assert!((1.0..65_536.0).contains(&figure), "a Python process's working set is a few MB, not {figure}");
    }
}
