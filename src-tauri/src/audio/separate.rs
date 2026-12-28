//! AI vocal separation with an MDX-Net model (UVR "Inst HQ 3") on ONNX
//! Runtime.
//!
//! The model maps the complex spectrogram of a stereo mix to the
//! spectrogram of its instrumental. Audio is processed in overlapping
//! chunks; each chunk's edges are discarded (`trim`) so seams are inaudible,
//! and finished segments are handed to the caller in order, which lets
//! playback start long before the whole song is done.
//!
//! The model runs on the GPU where ONNX Runtime has a backend for it
//! (DirectML on Windows, CoreML on Apple Silicon), on the CPU otherwise. In
//! Auto mode the GPU is tested once per model and computer: it must give the
//! CPU's result, clearly faster. Any GPU error falls back to the CPU.

#[cfg(has_ort)]
use ort::session::builder::GraphOptimizationLevel;
#[cfg(has_ort)]
use ort::session::Session;
#[cfg(has_ort)]
use ort::value::Tensor;
use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether this build can run the AI model (false on Intel Macs).
pub const AVAILABLE: bool = cfg!(has_ort);

/// The model works on 44.1 kHz stereo.
pub const MODEL_RATE: u32 = 44_100;

/// Where the separation model runs (the user's choice).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accel {
    /// The GPU when it is checked to give the same result faster, else the CPU.
    #[default]
    Auto,
    Gpu,
    Cpu,
}

/// The GPU backend of this build, if it has one: DirectML (any DirectX 12
/// GPU) on Windows, CoreML (GPU and Neural Engine) on Apple Silicon.
pub const GPU_BACKEND: Option<&str> = if !AVAILABLE {
    None
} else if cfg!(windows) {
    Some("DirectML")
} else if cfg!(target_os = "macos") {
    Some("CoreML")
} else {
    None
};

/// Outcome of the one-time GPU check for a model on this computer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GpuCheck {
    pub model: String,
    pub backend: String,
    /// The GPU ran the model and matched the CPU's result.
    pub ok: bool,
    /// Milliseconds per model chunk (6 s of audio) on each.
    pub gpu_ms: Option<f32>,
    pub cpu_ms: Option<f32>,
    pub error: Option<String>,
}

impl GpuCheck {
    /// Auto mode uses the GPU only when it is clearly faster.
    pub fn use_gpu(&self) -> bool {
        self.ok && matches!((self.gpu_ms, self.cpu_ms), (Some(g), Some(c)) if g < c * 0.8)
    }
}

/// Saved GPU checks, so the test runs once per model and computer.
pub fn load_checks(file: &Path) -> Vec<GpuCheck> {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_check(file: &Path, check: &GpuCheck) {
    let mut all = load_checks(file);
    all.retain(|c| !(c.model == check.model && c.backend == check.backend));
    all.push(check.clone());
    if let Ok(json) = serde_json::to_vec_pretty(&all) {
        let _ = std::fs::write(file, json);
    }
}

/// Hyper-parameters of UVR-MDX-NET-Inst_HQ_3 (from UVR's model table).
#[derive(Clone, Copy, Debug)]
pub struct MdxConfig {
    pub n_fft: usize,
    pub hop: usize,
    pub dim_f: usize,
    pub dim_t: usize,
    /// Level correction UVR applies to this model's output.
    pub compensate: f32,
}

impl MdxConfig {
    /// UVR-MDX-NET-Inst_HQ_3, as listed in UVR's model table.
    pub const INST_HQ_3: Self = Self { n_fft: 6144, hop: 1024, dim_f: 3072, dim_t: 256, compensate: 1.022 };
}

/// The separation model shipped with Open Karaoke.
pub struct ModelInfo {
    pub file: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub config: MdxConfig,
}

pub const MODEL: ModelInfo = ModelInfo {
    file: "UVR-MDX-NET-Inst_HQ_3.onnx",
    url: "https://github.com/TRvlvr/model_repo/releases/download/all_public_uvr_models/UVR-MDX-NET-Inst_HQ_3.onnx",
    sha256: "317554b07fe1ea5279a77f2b1520a41ea4b93432560c4ffd08792c30fddf9adc",
    config: MdxConfig::INST_HQ_3,
};

impl MdxConfig {
    /// Samples per model chunk.
    pub fn chunk(&self) -> usize {
        self.hop * (self.dim_t - 1)
    }
    /// Samples discarded at each edge of a chunk.
    pub fn trim(&self) -> usize {
        self.n_fft / 2
    }
    /// New samples produced per chunk.
    pub fn step(&self) -> usize {
        self.chunk() - 2 * self.trim()
    }
}

/// A short-time Fourier transform matching `torch.stft`/`torch.istft` with
/// `center=True`, reflect padding and a periodic Hann window, which is what
/// MDX-Net models were trained with.
pub struct Stft {
    n_fft: usize,
    hop: usize,
    window: Vec<f32>,
    fft: Arc<dyn RealToComplex<f32>>,
    ifft: Arc<dyn ComplexToReal<f32>>,
    frame: Vec<f32>,
    spec: Vec<Complex32>,
}

impl Stft {
    pub fn new(n_fft: usize, hop: usize) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n_fft);
        let ifft = planner.plan_fft_inverse(n_fft);
        let window = (0..n_fft)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n_fft as f32).cos())
            .collect();
        let spec = fft.make_output_vec();
        Self { n_fft, hop, window, fft, ifft, frame: vec![0.0; n_fft], spec }
    }

    pub fn bins(&self) -> usize {
        self.n_fft / 2 + 1
    }

    /// Frames for a signal of `len` samples.
    pub fn frames(&self, len: usize) -> usize {
        1 + len / self.hop
    }

    /// Forward transform; calls `out(frame, bins)` for each frame.
    pub fn forward(&mut self, x: &[f32], mut out: impl FnMut(usize, &[Complex32])) {
        let pad = self.n_fft / 2;
        let len = x.len() as isize;
        let reflect = |j: isize| -> f32 {
            let mut i = j - pad as isize;
            if i < 0 {
                i = -i;
            }
            if i >= len {
                i = 2 * (len - 1) - i;
            }
            x[i.clamp(0, len - 1) as usize]
        };
        for t in 0..self.frames(x.len()) {
            let start = (t * self.hop) as isize;
            for (k, v) in self.frame.iter_mut().enumerate() {
                *v = reflect(start + k as isize) * self.window[k];
            }
            let _ = self.fft.process(&mut self.frame, &mut self.spec);
            out(t, &self.spec);
        }
    }

    /// Inverse transform of `frames` frames into `len` samples. `get(frame,
    /// spec)` must fill the full one-sided spectrum of each frame.
    pub fn inverse(&mut self, frames: usize, len: usize, mut get: impl FnMut(usize, &mut [Complex32])) -> Vec<f32> {
        let n = self.n_fft;
        let pad = n / 2;
        let total = (frames - 1) * self.hop + n;
        let mut acc = vec![0f32; total];
        let mut env = vec![0f32; total];
        for t in 0..frames {
            get(t, &mut self.spec);
            // A real signal's DC and Nyquist bins are purely real.
            self.spec[0].im = 0.0;
            let last = self.spec.len() - 1;
            self.spec[last].im = 0.0;
            let _ = self.ifft.process(&mut self.spec, &mut self.frame);
            let off = t * self.hop;
            for k in 0..n {
                let w = self.window[k];
                acc[off + k] += self.frame[k] / n as f32 * w;
                env[off + k] += w * w;
            }
        }
        (0..len)
            .map(|i| {
                let e = env[i + pad];
                if e > 1e-8 {
                    acc[i + pad] / e
                } else {
                    0.0
                }
            })
            .collect()
    }
}

#[cfg(has_ort)]
pub struct Separator {
    session: Session,
    /// Must outlive the session.
    env: ort::environment::Environment,
    cfg: MdxConfig,
    stft: Stft,
    model: PathBuf,
    /// The session runs on the GPU backend ([`GPU_BACKEND`]).
    gpu: bool,
    /// CPU threads (when on the CPU, or after falling back to it).
    threads: usize,
}

/// ONNX Runtime allows a single environment per process: every model
/// (and the GPU check) shares this one.
#[cfg(has_ort)]
fn environment() -> Result<ort::environment::Environment, String> {
    static ENV: std::sync::Mutex<Option<ort::environment::Environment>> = std::sync::Mutex::new(None);
    let mut env = ENV.lock().unwrap_or_else(|e| e.into_inner());
    if env.is_none() {
        *env = Some(ort::init().with_name("open-karaoke").build().map_err(|e| format!("Could not start ONNX Runtime: {e}"))?);
    }
    Ok(env.clone().expect("set above"))
}

#[cfg(has_ort)]
fn cpu_threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
}

/// The GPU execution provider of this platform (see [`GPU_BACKEND`]).
#[cfg(has_ort)]
fn gpu_provider() -> Option<ort::ep::ExecutionProviderDispatch> {
    #[cfg(windows)]
    return Some(
        ort::ep::DirectML::default()
            // The discrete GPU on laptops that have two.
            .with_performance_preference(ort::ep::directml::PerformancePreference::HighPerformance)
            .build()
            .error_on_failure(),
    );
    #[cfg(target_os = "macos")]
    return Some(
        ort::ep::CoreML::default()
            .with_model_format(ort::ep::coreml::ModelFormat::MLProgram)
            .with_compute_units(ort::ep::coreml::ComputeUnits::All)
            .with_static_input_shapes(true)
            .build()
            .error_on_failure(),
    );
    #[allow(unreachable_code)]
    None
}

#[cfg(has_ort)]
fn build_session(env: &ort::environment::Environment, model: &Path, gpu: bool, threads: usize) -> Result<Session, String> {
    let fail = |e: &dyn std::fmt::Display| format!("Could not load the vocal separation model: {e}");
    let mut b = Session::builder(env)
        .map_err(|e| fail(&e))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| fail(&e))?
        // Keep peak memory low enough for 8 GB machines: the default arena
        // and pre-planned memory patterns hold gigabytes for this model.
        // (DirectML also requires memory patterns off.)
        .with_memory_pattern(false)
        .map_err(|e| fail(&e))?;
    if gpu {
        let ep = gpu_provider().ok_or("This computer has no supported GPU backend")?;
        b = b
            .with_parallel_execution(false)
            .map_err(|e| fail(&e))?
            // The GPU does the work: a couple of CPU threads are plenty.
            .with_intra_threads(2)
            .map_err(|e| fail(&e))?
            .with_execution_providers([ep])
            .map_err(|e| fail(&e))?;
    } else {
        b = b
            .with_intra_threads(threads)
            .map_err(|e| fail(&e))?
            .with_allocator(
                ort::memory::MemoryInfo::new(
                    ort::memory::AllocationDevice::CPU,
                    0,
                    ort::memory::AllocatorType::Device,
                    ort::memory::MemoryType::Default,
                )
                .map_err(|e| fail(&e))?,
            )
            .map_err(|e| fail(&e))?;
    }
    b.commit_from_file(model).map_err(|e| fail(&e))
}

/// One model chunk through `session`.
#[cfg(has_ort)]
fn run_chunk(session: &mut Session, cfg: MdxConfig, input: &[f32]) -> Result<Vec<f32>, String> {
    let tensor = Tensor::from_array(([1usize, 4, cfg.dim_f, cfg.dim_t], input.to_vec())).map_err(|e| e.to_string())?;
    let outputs = session.run(ort::inputs![tensor]).map_err(|e| format!("Separation failed: {e}"))?;
    let (_, out) = outputs[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
    if out.len() < 4 * cfg.dim_f * cfg.dim_t {
        return Err("The separation model returned an unexpected shape".into());
    }
    Ok(out.to_vec())
}

/// The model's input shape, trusted over the defaults.
#[cfg(has_ort)]
fn model_config(session: &Session, spec: MdxConfig) -> MdxConfig {
    let mut cfg = spec;
    if let Some(shape) = session.inputs().first().and_then(|i| i.dtype().tensor_shape()) {
        if shape.len() == 4 && shape[2] > 0 && shape[3] > 0 {
            cfg.dim_f = shape[2] as usize;
            cfg.dim_t = shape[3] as usize;
        }
    }
    cfg
}

/// A realistic model input: the spectrogram of a few seconds of harmonics
/// and noise, so the GPU check exercises the model like a song would.
#[cfg(has_ort)]
fn probe_input(cfg: MdxConfig, stft: &mut Stft) -> Vec<f32> {
    let len = cfg.chunk();
    let plane = cfg.dim_f * cfg.dim_t;
    let mut seed = 0x2545_f491_u32;
    let mut input = vec![0f32; 4 * plane];
    for ch in 0..2 {
        let x: Vec<f32> = (0..len)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let t = i as f32 / MODEL_RATE as f32;
                let tone: f32 = (1..8).map(|h| (std::f32::consts::TAU * 220.0 * h as f32 * t + ch as f32).sin() / h as f32).sum();
                tone * 0.15 + (seed as f32 / u32::MAX as f32 - 0.5) * 0.05
            })
            .collect();
        let (re, im) = ((ch * 2) * plane, (ch * 2 + 1) * plane);
        stft.forward(&x, |t, spec| {
            for f in 0..cfg.dim_f {
                input[re + f * cfg.dim_t + t] = spec[f].re;
                input[im + f * cfg.dim_t + t] = spec[f].im;
            }
        });
    }
    input
}

/// Time one chunk (after a warm-up run, which includes compiling for the GPU).
#[cfg(has_ort)]
fn timed(session: &mut Session, cfg: MdxConfig, input: &[f32]) -> Result<(Vec<f32>, f32), String> {
    run_chunk(session, cfg, input)?;
    let t = std::time::Instant::now();
    let out = run_chunk(session, cfg, input)?;
    Ok((out, t.elapsed().as_secs_f32() * 1000.0))
}

#[cfg(has_ort)]
impl Separator {
    /// Load the model. `accel` picks CPU or GPU; in auto mode the GPU is
    /// tested once (same result, faster?) and the verdict kept in `checks`.
    /// `threads` limits the CPU threads (the GPU needs few anyway): a song
    /// prepared ahead while someone sings must leave the CPU to their voice.
    pub fn load(model: &Path, spec: MdxConfig, accel: Accel, checks: &Path, threads: Option<usize>) -> Result<Self, String> {
        let threads = threads.unwrap_or_else(cpu_threads).clamp(1, cpu_threads());
        let env = environment()?;
        let want_gpu = match (accel, GPU_BACKEND) {
            (_, None) | (Accel::Cpu, _) => false,
            (Accel::Gpu, _) => true,
            (Accel::Auto, Some(_)) => Self::check(&env, model, spec, checks).use_gpu(),
        };
        if want_gpu {
            match build_session(&env, model, true, threads) {
                Ok(session) => return Ok(Self::new(env, session, spec, model, true, threads)),
                // Forced GPU that can't start: the CPU still works.
                Err(e) => eprintln!("GPU separation unavailable, using the CPU: {e}"),
            }
        }
        let session = build_session(&env, model, false, threads)?;
        Ok(Self::new(env, session, spec, model, false, threads))
    }

    fn new(env: ort::environment::Environment, session: Session, spec: MdxConfig, model: &Path, gpu: bool, threads: usize) -> Self {
        let cfg = model_config(&session, spec);
        let stft = Stft::new(cfg.n_fft, cfg.hop);
        Self { session, env, cfg, stft, model: model.to_path_buf(), gpu, threads }
    }

    /// The saved GPU check for this model, running it first if there is none.
    pub fn check(env: &ort::environment::Environment, model: &Path, spec: MdxConfig, checks: &Path) -> GpuCheck {
        // One check at a time (startup's and a song's): the second waits
        // and then finds the result saved.
        static CHECKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = CHECKING.lock().unwrap_or_else(|e| e.into_inner());
        let name = model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let backend = GPU_BACKEND.unwrap_or("none").to_string();
        if let Some(c) = load_checks(checks).into_iter().find(|c| c.model == name && c.backend == backend) {
            return c;
        }
        let mut check = GpuCheck { model: name, backend, ok: false, gpu_ms: None, cpu_ms: None, error: None };
        let result = (|| -> Result<(), String> {
            let mut gpu = build_session(env, model, true, cpu_threads())?;
            let cfg = model_config(&gpu, spec);
            let mut stft = Stft::new(cfg.n_fft, cfg.hop);
            let input = probe_input(cfg, &mut stft);
            let (g_out, g_ms) = timed(&mut gpu, cfg, &input)?;
            check.gpu_ms = Some(g_ms);
            drop(gpu);
            let mut cpu = build_session(env, model, false, cpu_threads())?;
            let (c_out, c_ms) = timed(&mut cpu, cfg, &input)?;
            check.cpu_ms = Some(c_ms);
            // Same result? GPUs compute in a different order (and some in
            // lower precision): compare the error to the output's level.
            let (mut err, mut level) = (0f64, 0f64);
            for (g, c) in g_out.iter().zip(&c_out) {
                err += ((g - c) as f64).powi(2);
                level += (*c as f64).powi(2);
            }
            let rel = (err / level.max(1e-12)).sqrt();
            if !rel.is_finite() || rel > 1e-2 {
                return Err(format!("the GPU's result differs from the CPU's ({:.2}%)", rel * 100.0));
            }
            check.ok = true;
            Ok(())
        })();
        if let Err(e) = result {
            check.error = Some(e);
        }
        save_check(checks, &check);
        check
    }

    /// Runs on the GPU backend.
    pub fn on_gpu(&self) -> bool {
        self.gpu
    }

    pub fn config(&self) -> MdxConfig {
        self.cfg
    }

    fn infer(&mut self, input: &[f32]) -> Result<Vec<f32>, String> {
        match run_chunk(&mut self.session, self.cfg, input) {
            Err(e) if self.gpu => {
                // The GPU failed (driver reset, out of memory…): carry on on
                // the CPU from this chunk.
                eprintln!("GPU separation failed, switching to the CPU: {e}");
                self.session = build_session(&self.env, &self.model, false, self.threads)?;
                self.gpu = false;
                run_chunk(&mut self.session, self.cfg, input)
            }
            r => r,
        }
    }

    /// Separate interleaved stereo at [`MODEL_RATE`]. `on_segment` receives
    /// consecutive pieces of the instrumental (interleaved stereo) and the
    /// fraction done; return `false` from it to cancel.
    pub fn run(&mut self, mix: &[f32], mut on_segment: impl FnMut(&[f32], f32) -> bool) -> Result<(), String> {
        let cfg = self.cfg;
        let n = mix.len() / 2;
        if n == 0 {
            return Ok(());
        }
        let (chunk, trim, step) = (cfg.chunk(), cfg.trim(), cfg.step());
        let frames = self.stft.frames(chunk);
        if frames != cfg.dim_t {
            return Err(format!("Unexpected model shape: {} frames, model wants {}", frames, cfg.dim_t));
        }
        let bins = self.stft.bins();
        let plane = cfg.dim_f * cfg.dim_t;

        // Planar channels padded with `trim` silence in front and enough at
        // the back to fill the last chunk.
        let pad_end = step - n % step + trim;
        let padded_len = trim + n + pad_end;
        let mut planar = [vec![0f32; padded_len], vec![0f32; padded_len]];
        for i in 0..n {
            planar[0][trim + i] = mix[i * 2];
            planar[1][trim + i] = mix[i * 2 + 1];
        }

        let chunks = n.div_ceil(step);
        let mut input = vec![0f32; 4 * plane];
        let mut seg = Vec::with_capacity(step * 2);
        for c in 0..chunks {
            let start = c * step;
            // Spectrogram → [1, 4, dim_f, dim_t]: (ch0 re, ch0 im, ch1 re, ch1 im).
            for ch in 0..2 {
                let x = &planar[ch][start..start + chunk];
                let base_re = (ch * 2) * plane;
                let base_im = (ch * 2 + 1) * plane;
                self.stft.forward(x, |t, spec| {
                    for f in 0..cfg.dim_f {
                        input[base_re + f * cfg.dim_t + t] = spec[f].re;
                        input[base_im + f * cfg.dim_t + t] = spec[f].im;
                    }
                });
            }
            let out = self.infer(&input)?;

            // Back to audio, keeping only the trimmed centre of the chunk.
            let mut chans: [Vec<f32>; 2] = [Vec::new(), Vec::new()];
            for (ch, dst) in chans.iter_mut().enumerate() {
                let base_re = (ch * 2) * plane;
                let base_im = (ch * 2 + 1) * plane;
                *dst = self.stft.inverse(frames, chunk, |t, spec| {
                    for (f, s) in spec.iter_mut().enumerate().take(bins) {
                        *s = if f < cfg.dim_f {
                            Complex32::new(out[base_re + f * cfg.dim_t + t], out[base_im + f * cfg.dim_t + t])
                        } else {
                            Complex32::new(0.0, 0.0)
                        };
                    }
                });
            }
            let keep = step.min(n - start);
            seg.clear();
            for i in 0..keep {
                seg.push(chans[0][trim + i] * cfg.compensate);
                seg.push(chans[1][trim + i] * cfg.compensate);
            }
            if !on_segment(&seg, (c + 1) as f32 / chunks as f32) {
                return Err("cancelled".into());
            }
        }
        Ok(())
    }
}

/// The GPU check for `model` (see [`Separator::check`]); `fresh` runs it
/// again instead of using the saved result.
#[cfg(has_ort)]
pub fn gpu_check(model: &Path, spec: MdxConfig, checks: &Path, fresh: bool) -> Result<GpuCheck, String> {
    if GPU_BACKEND.is_none() {
        return Err("This computer has no supported GPU backend".into());
    }
    if fresh {
        let name = model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut all = load_checks(checks);
        all.retain(|c| c.model != name);
        let _ = std::fs::write(checks, serde_json::to_vec_pretty(&all).unwrap_or_default());
    }
    Ok(Separator::check(&environment()?, model, spec, checks))
}

#[cfg(not(has_ort))]
pub fn gpu_check(_model: &Path, _spec: MdxConfig, _checks: &Path, _fresh: bool) -> Result<GpuCheck, String> {
    Err(UNAVAILABLE.into())
}

/// Stand-in for builds without ONNX Runtime; callers check [`AVAILABLE`].
#[cfg(not(has_ort))]
pub struct Separator {
    cfg: MdxConfig,
}

#[cfg(not(has_ort))]
impl Separator {
    pub fn load(_model: &Path, _spec: MdxConfig, _accel: Accel, _checks: &Path, _threads: Option<usize>) -> Result<Self, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn on_gpu(&self) -> bool {
        false
    }

    pub fn config(&self) -> MdxConfig {
        self.cfg
    }

    pub fn run(&mut self, _mix: &[f32], _on_segment: impl FnMut(&[f32], f32) -> bool) -> Result<(), String> {
        Err(UNAVAILABLE.into())
    }
}

pub const UNAVAILABLE: &str = "AI separation isn't available on Intel Macs yet";

// ------------------------------------------------------- growing buffer --

/// A fixed-size sample buffer filled front to back by one writer while the
/// audio thread reads the part already written. Samples below the `ready`
/// watermark are never written again, so readers need no lock.
pub struct Growing {
    data: Box<[std::cell::UnsafeCell<f32>]>,
    ready: std::sync::atomic::AtomicUsize,
    done: std::sync::atomic::AtomicBool,
}

// SAFETY: the single `GrowingWriter` only writes at indices >= `ready` and
// publishes them with a Release store; readers only touch indices < `ready`
// observed with an Acquire load, so no sample is accessed concurrently.
unsafe impl Sync for Growing {}
unsafe impl Send for Growing {}

impl Growing {
    /// Create a buffer of `len` samples and its unique writer.
    pub fn new(len: usize) -> (Arc<Self>, GrowingWriter) {
        let data = (0..len).map(|_| std::cell::UnsafeCell::new(0.0)).collect();
        let g = Arc::new(Self {
            data,
            ready: std::sync::atomic::AtomicUsize::new(0),
            done: std::sync::atomic::AtomicBool::new(false),
        });
        (g.clone(), GrowingWriter { buf: g })
    }

    pub fn capacity(&self) -> usize {
        self.data.len()
    }

    pub fn ready(&self) -> usize {
        self.ready.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn is_done(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The finished prefix.
    pub fn ready_slice(&self) -> &[f32] {
        let n = self.ready();
        // SAFETY: see the `Sync` impl; `UnsafeCell<f32>` has f32's layout.
        unsafe { std::slice::from_raw_parts(self.data.as_ptr() as *const f32, n) }
    }
}

/// The only handle allowed to write into a [`Growing`] buffer.
pub struct GrowingWriter {
    buf: Arc<Growing>,
}

impl GrowingWriter {
    /// Append samples; anything beyond the capacity is dropped.
    pub fn append(&mut self, s: &[f32]) {
        let start = self.buf.ready.load(std::sync::atomic::Ordering::Relaxed);
        let n = s.len().min(self.buf.data.len() - start);
        for (i, &v) in s[..n].iter().enumerate() {
            // SAFETY: index >= ready, so no reader can be looking at it.
            unsafe { *self.buf.data[start + i].get() = v };
        }
        self.buf.ready.store(start + n, std::sync::atomic::Ordering::Release);
    }

    pub fn finish(self) {
        // Treat the rest as silence; readers may play it immediately.
        let cap = self.buf.data.len();
        self.buf.ready.store(cap, std::sync::atomic::Ordering::Release);
        self.buf.done.store(true, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stft_round_trip_is_transparent() {
        let cfg = MdxConfig::INST_HQ_3;
        let mut st = Stft::new(cfg.n_fft, cfg.hop);
        let len = cfg.chunk();
        let x: Vec<f32> = (0..len)
            .map(|i| ((i as f32 * 0.013).sin() + (i as f32 * 0.0021).cos() * 0.5) * 0.4)
            .collect();
        let frames = st.frames(len);
        assert_eq!(frames, cfg.dim_t);
        let mut spec = vec![vec![Complex32::new(0.0, 0.0); st.bins()]; frames];
        st.forward(&x, |t, s| spec[t].copy_from_slice(s));
        let y = st.inverse(frames, len, |t, s| s.copy_from_slice(&spec[t]));
        let err = x.iter().zip(&y).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 1e-4, "max error {err}");
    }

    #[test]
    fn gpu_used_only_when_ok_and_clearly_faster() {
        let c = |ok, gpu, cpu| GpuCheck { model: "m".into(), backend: "b".into(), ok, gpu_ms: gpu, cpu_ms: cpu, error: None };
        assert!(c(true, Some(400.0), Some(5000.0)).use_gpu());
        assert!(!c(true, Some(900.0), Some(1000.0)).use_gpu(), "barely faster: stay on the CPU");
        assert!(!c(false, Some(400.0), Some(5000.0)).use_gpu(), "different result");
        assert!(!c(true, None, Some(5000.0)).use_gpu());

        let file = std::env::temp_dir().join(format!("ok-gpu-checks-{}.json", std::process::id()));
        save_check(&file, &c(true, Some(1.0), Some(2.0)));
        save_check(&file, &c(false, None, None)); // same model + backend: replaces
        let all = load_checks(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(all.len(), 1);
        assert!(!all[0].ok);
    }

    #[test]
    fn growing_buffer_publishes_in_order() {
        let (g, mut w) = Growing::new(10);
        assert_eq!(g.ready_slice().len(), 0);
        w.append(&[1.0, 2.0, 3.0]);
        assert_eq!(g.ready_slice(), &[1.0, 2.0, 3.0]);
        w.append(&[4.0; 20]);
        assert_eq!(g.ready_slice().len(), 10);
        w.finish();
        assert!(g.is_done());
    }
}
