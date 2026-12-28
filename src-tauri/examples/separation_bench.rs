//! Compares AI separation on the GPU and the CPU on a real song: the app's
//! GPU check, then the speed of each and how close their instrumentals are.
//!
//! `cargo run --release --example separation_bench -- model.onnx song.m4a [seconds]`
use open_karaoke_lib::audio::{decode, separate};
use std::path::Path;
use std::time::Instant;

fn separate(model: &Path, accel: separate::Accel, threads: Option<usize>, mix: &[f32], checks: &Path) -> (Vec<f32>, f64, bool) {
    let t = Instant::now();
    let mut sep = separate::Separator::load(model, separate::MODEL.config, accel, checks, threads).expect("load model");
    let load = t.elapsed().as_secs_f64();
    let on_gpu = sep.on_gpu();
    let mut out = Vec::with_capacity(mix.len());
    let t = Instant::now();
    sep.run(mix, |seg, _| {
        out.extend_from_slice(seg);
        true
    })
    .expect("separate");
    let secs = t.elapsed().as_secs_f64();
    println!("  model load {load:.1} s, separation {secs:.1} s");
    (out, secs, on_gpu)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model = Path::new(args.first().expect("path to the .onnx model"));
    let song = Path::new(args.get(1).expect("path to a song"));
    let seconds: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(60.0);

    let mut mix = decode::decode_file(song, separate::MODEL_RATE).expect("decode");
    mix.truncate((seconds * separate::MODEL_RATE as f64) as usize * 2);
    let audio_secs = mix.len() as f64 / 2.0 / separate::MODEL_RATE as f64;
    println!("{audio_secs:.0} s of audio, GPU backend: {:?}", separate::GPU_BACKEND);

    let checks = std::env::temp_dir().join("open-karaoke-gpu-check-bench.json");
    let _ = std::fs::remove_file(&checks);
    let t = Instant::now();
    let check = separate::gpu_check(model, separate::MODEL.config, &checks, true);
    println!("GPU check ({:.1} s): {check:?}", t.elapsed().as_secs_f64());
    if let Ok(c) = &check {
        println!("  auto mode would use the {}", if c.use_gpu() { "GPU" } else { "CPU" });
    }

    println!("GPU:");
    let (gpu, g_secs, on_gpu) = separate(model, separate::Accel::Gpu, Some(2), &mix, &checks);
    println!("  ran on the GPU: {on_gpu}, {:.1}x real time", audio_secs / g_secs);
    println!("CPU (all cores):");
    let (cpu, c_secs, _) = separate(model, separate::Accel::Cpu, None, &mix, &checks);
    println!("  {:.1}x real time", audio_secs / c_secs);
    // What a team battle's next song gets while someone sings, without a GPU.
    println!("CPU (2 threads, as when preparing the next song during a round):");
    let (_, l_secs, _) = separate(model, separate::Accel::Cpu, Some(2), &mix, &checks);
    println!("  {:.1}x real time", audio_secs / l_secs);

    let (mut err, mut level, mut peak) = (0f64, 0f64, 0f32);
    for (g, c) in gpu.iter().zip(&cpu) {
        err += ((g - c) as f64).powi(2);
        level += (*c as f64).powi(2);
        peak = peak.max((g - c).abs());
    }
    let rel = (err / level.max(1e-12)).sqrt();
    println!(
        "GPU vs CPU instrumental: difference {:.1} dB below the signal (peak {peak:.5}); GPU {:.1}x faster",
        -20.0 * rel.max(1e-12).log10(),
        c_secs / g_secs
    );
    let _ = std::fs::remove_file(&checks);
}
