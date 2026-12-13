use crate::settings::{
    apply_ffmpeg_env, resolve_python_exe, studio_python_dir, AppSettings,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainLogEvent {
    pub line: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainDoneEvent {
    pub ok: bool,
    pub message: String,
    pub embed_path: Option<String>,
    /// True when the user cancelled mid-run (job may be resumable).
    #[serde(default)]
    pub cancelled: bool,
    /// True when pipeline paused for manual slice review.
    #[serde(default)]
    pub paused_for_review: bool,
    #[serde(default)]
    pub job_dir: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainProgressEvent {
    pub step: u32,
    pub total: u32,
    pub name: String,
    /// 0.0–1.0 progress within the current step.
    pub fraction: f64,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainResumeInfo {
    pub input_dir: String,
    pub speaker_name: String,
    pub input_mode: String,
    pub job_dir: String,
    #[serde(default = "default_train_speed")]
    pub speed: f64,
    #[serde(default)]
    pub vocal_separate: bool,
    #[serde(default = "default_vocal_model")]
    pub vocal_model: String,
    #[serde(default = "default_review_mode")]
    pub review_mode: String,
    /// Raw-mode slicer: "silence" (pydub) or "silero" (Silero VAD).
    #[serde(default = "default_slice_method")]
    pub slice_method: String,
    /// Waiting for user to finish SliceReviewView.
    #[serde(default)]
    pub paused_for_review: bool,
}

fn default_train_speed() -> f64 {
    1.0
}

fn default_vocal_model() -> String {
    crate::settings::DEFAULT_VOCAL_SEPARATOR_MODEL.into()
}

fn default_review_mode() -> String {
    "manual".into()
}

fn default_slice_method() -> String {
    "silence".into()
}

fn normalize_slice_method(v: &str) -> String {
    let t = v.trim().to_ascii_lowercase();
    if t == "silero" || t == "vad" || t == "silero-vad" || t == "silero_vad" {
        "silero".into()
    } else {
        "silence".into()
    }
}

pub struct TrainState {
    pub running: AtomicBool,
    pub cancel_requested: AtomicBool,
    pub child_pid: Mutex<Option<u32>>,
    pub resume: Mutex<Option<TrainResumeInfo>>,
}

impl Default for TrainState {
    fn default() -> Self {
        Self {
            running: AtomicBool::new(false),
            cancel_requested: AtomicBool::new(false),
            child_pid: Mutex::new(None),
            resume: Mutex::new(None),
        }
    }
}

fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn cancel_train_job(train_state: &TrainState) -> Result<(), String> {
    if !train_state.running.load(Ordering::SeqCst) {
        return Err("学習ジョブは実行中ではありません".into());
    }
    train_state.cancel_requested.store(true, Ordering::SeqCst);
    if let Some(pid) = *train_state.child_pid.lock() {
        kill_process_tree(pid);
    }
    Ok(())
}

fn train_resume_path() -> PathBuf {
    crate::settings::settings_path()
        .parent()
        .map(|p| p.join("train_resume.json"))
        .unwrap_or_else(|| PathBuf::from("train_resume.json"))
}

fn persist_resume_info(info: &TrainResumeInfo) {
    let path = train_resume_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(info) {
        let _ = std::fs::write(path, text + "\n");
    }
}

fn load_persisted_resume_info() -> Option<TrainResumeInfo> {
    let path = train_resume_path();
    if !path.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let info: TrainResumeInfo = serde_json::from_str(&text).ok()?;
    if info.job_dir.trim().is_empty() {
        return None;
    }
    // Stale file after review completed.
    if !info.paused_for_review {
        return Some(info);
    }
    if pending_manual_review_dir(&info.job_dir, &info.review_mode).is_some() {
        Some(info)
    } else {
        let _ = std::fs::remove_file(&path);
        None
    }
}

fn speaker_from_job_dir_name(name: &str) -> String {
    // "{speaker}_{YYYYMMDD}_{HHMMSS}"
    let bytes = name.as_bytes();
    if bytes.len() >= 16 {
        let stamp = &name[name.len().saturating_sub(15)..];
        if stamp.len() == 15
            && stamp.as_bytes().get(8) == Some(&b'_')
            && stamp[..8].chars().all(|c| c.is_ascii_digit())
            && stamp[9..].chars().all(|c| c.is_ascii_digit())
        {
            let prefix = &name[..name.len() - 16];
            if !prefix.is_empty() {
                return prefix.to_string();
            }
        }
    }
    name.to_string()
}

/// Newest studio_jobs/* still waiting for manual slice review.
pub fn discover_pending_review_resume(irodori_root: &str) -> Option<TrainResumeInfo> {
    let jobs = PathBuf::from(irodori_root.trim()).join("data").join("studio_jobs");
    let entries = std::fs::read_dir(&jobs).ok()?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let jd = path.to_string_lossy().into_owned();
        if pending_manual_review_dir(&jd, "manual").is_none() {
            continue;
        }
        let ready = path.join("slice_review").join("ready.json");
        let modified = std::fs::metadata(&ready)
            .and_then(|m| m.modified())
            .or_else(|_| std::fs::metadata(&path).and_then(|m| m.modified()))
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        match &best {
            Some((t, _)) if *t >= modified => {}
            _ => best = Some((modified, path)),
        }
    }
    let (_t, path) = best?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let speaker = speaker_from_job_dir_name(&name);
    let vocals = path.join("vocals");
    let sliced = path.join("sliced");
    let vocal_separate = path.join(".done_separate_vocals").is_file() || vocals.is_dir();
    let input_dir = if vocals.is_dir() {
        vocals
    } else if sliced.is_dir() {
        sliced
    } else {
        path.clone()
    };
    Some(TrainResumeInfo {
        input_dir: input_dir.to_string_lossy().into_owned(),
        speaker_name: speaker,
        input_mode: "raw".into(),
        job_dir: path.to_string_lossy().into_owned(),
        speed: 1.0,
        vocal_separate,
        vocal_model: default_vocal_model(),
        review_mode: "manual".into(),
        slice_method: "silero".into(),
        paused_for_review: true,
    })
}

pub fn get_resume_info(train_state: &TrainState) -> Option<TrainResumeInfo> {
    {
        let guard = train_state.resume.lock();
        if let Some(info) = guard.clone().filter(|r| !r.job_dir.trim().is_empty()) {
            return Some(info);
        }
    }
    if let Some(info) = load_persisted_resume_info() {
        *train_state.resume.lock() = Some(info.clone());
        return Some(info);
    }
    None
}

/// Memory → disk → scan studio_jobs for a review-paused job.
pub fn get_resume_info_or_discover(
    train_state: &TrainState,
    irodori_root: &str,
) -> Option<TrainResumeInfo> {
    if let Some(info) = get_resume_info(train_state) {
        return Some(info);
    }
    let info = discover_pending_review_resume(irodori_root)?;
    *train_state.resume.lock() = Some(info.clone());
    persist_resume_info(&info);
    Some(info)
}

pub fn set_resume_info(train_state: &TrainState, info: TrainResumeInfo) {
    persist_resume_info(&info);
    *train_state.resume.lock() = Some(info);
}

pub fn clear_resume_info(train_state: &TrainState) {
    *train_state.resume.lock() = None;
    let _ = std::fs::remove_file(train_resume_path());
}

/// Line iterator that never drops a line on invalid UTF-8.
///
/// `BufReader::lines().flatten()` silently discards any line that is not
/// valid UTF-8. On Japanese Windows a Python child without UTF-8 mode writes
/// cp932 to the pipe, so `JOB_DIR=` / `REVIEW_READY=` lines containing a
/// Japanese speaker name vanished and the manual-review pause was mistaken
/// for a finished pipeline.
fn lossy_lines<R: std::io::Read>(reader: R) -> impl Iterator<Item = String> {
    let mut reader = BufReader::new(reader);
    std::iter::from_fn(move || {
        let mut buf: Vec<u8> = Vec::new();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => None,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
                    buf.pop();
                }
                Some(String::from_utf8_lossy(&buf).into_owned())
            }
            Err(_) => None,
        }
    })
}

fn extract_review_ready(line: &str) -> Option<String> {
    const MARKER: &str = "REVIEW_READY=";
    let trimmed = line.trim();
    let rest = if let Some(r) = trimmed.strip_prefix(MARKER) {
        r
    } else if let Some(idx) = trimmed.find(MARKER) {
        &trimmed[idx + MARKER.len()..]
    } else {
        return None;
    };
    let jd = rest.trim();
    if jd.is_empty() {
        None
    } else {
        Some(jd.to_string())
    }
}

fn pending_manual_review_dir(job_dir: &str, review_mode: &str) -> Option<String> {
    if crate::settings::normalize_slice_review_mode(review_mode) != "manual" {
        return None;
    }
    let root = PathBuf::from(job_dir.trim());
    if !root.is_dir() {
        return None;
    }
    if root.join(".done_review").is_file() {
        return None;
    }
    let review = root.join("slice_review");
    if review.join("metrics.json").is_file() || review.join("ready.json").is_file() {
        Some(root.to_string_lossy().into_owned())
    } else {
        None
    }
}

/// Last-resort lookup when `JOB_DIR=` / `REVIEW_READY=` were not observed:
/// scan `{irodori_root}/data/studio_jobs/{speaker}_*` for the newest job that
/// was touched after `started_at` and is still waiting for manual review.
fn find_recent_paused_review_dir(
    irodori_root: &str,
    speaker_name: &str,
    review_mode: &str,
    started_at: std::time::SystemTime,
) -> Option<String> {
    if crate::settings::normalize_slice_review_mode(review_mode) != "manual" {
        return None;
    }
    let jobs = PathBuf::from(irodori_root).join("data").join("studio_jobs");
    let entries = std::fs::read_dir(&jobs).ok()?;
    let prefix = format!("{}_", speaker_name.trim());
    let mut best: Option<(std::time::SystemTime, String)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !prefix.trim_end_matches('_').is_empty() && !name.starts_with(&prefix) {
            continue;
        }
        let ready = path.join("slice_review").join("ready.json");
        if !ready.is_file() {
            continue;
        }
        let Ok(modified) = std::fs::metadata(&ready).and_then(|m| m.modified()) else {
            continue;
        };
        if modified < started_at {
            continue;
        }
        let Some(jd) = pending_manual_review_dir(&path.to_string_lossy(), review_mode) else {
            continue;
        };
        match &best {
            Some((t, _)) if *t >= modified => {}
            _ => best = Some((modified, jd)),
        }
    }
    best.map(|(_, jd)| jd)
}

fn parse_step_line(line: &str) -> Option<(u32, u32, String)> {
    let rest = line.strip_prefix("STEP ")?;
    let (nums, name) = rest.split_once(' ')?;
    let (n, m) = nums.split_once('/')?;
    let step = n.parse().ok()?;
    let total = m.parse().ok()?;
    Some((step, total, name.trim().to_string()))
}

fn parse_progress_line(line: &str) -> Option<TrainProgressEvent> {
    let json = line.strip_prefix("PROGRESS\t")?;
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let step = v.get("step")?.as_u64()? as u32;
    let total = v.get("total")?.as_u64()? as u32;
    let name = v
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let fraction = v.get("fraction").and_then(|x| x.as_f64()).unwrap_or(0.0);
    let detail = v
        .get("detail")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());
    Some(TrainProgressEvent {
        step,
        total,
        name,
        fraction: fraction.clamp(0.0, 1.0),
        detail,
    })
}

pub fn start_train_job(
    app: AppHandle,
    settings: AppSettings,
    input_dir: String,
    speaker_name: String,
    // "raw" | "sliced" | "reuse" (past studio_jobs → new embedding on current engine).
    input_mode: String,
    speed: f64,
    vocal_separate: bool,
    vocal_model: Option<String>,
    job_dir: Option<String>,
    review_mode: Option<String>,
    slice_method: Option<String>,
    reuse_from_job: Option<String>,
    train_state: Arc<TrainState>,
) -> Result<(), String> {
    if train_state.running.swap(true, Ordering::SeqCst) {
        return Err("training job already running".into());
    }
    train_state.cancel_requested.store(false, Ordering::SeqCst);
    *train_state.child_pid.lock() = None;

    let python_dir = match studio_python_dir() {
        Ok(d) => d,
        Err(e) => {
            train_state.running.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };
    let pipeline = python_dir.join("run_train_pipeline.py");
    if !pipeline.is_file() {
        train_state.running.store(false, Ordering::SeqCst);
        return Err(format!("pipeline not found: {}", pipeline.display()));
    }

    let is_reuse = input_mode.eq_ignore_ascii_case("reuse");
    let mode = if is_reuse || input_mode.eq_ignore_ascii_case("sliced") {
        "sliced"
    } else {
        "raw"
    };
    let reuse_from_job = reuse_from_job
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string());
    if is_reuse && reuse_from_job.is_none() {
        train_state.running.store(false, Ordering::SeqCst);
        return Err("過去ジョブのフォルダを指定してください".into());
    }
    let speed = if is_reuse {
        1.0
    } else if speed.is_finite() {
        speed.clamp(0.5, 2.0)
    } else {
        1.0
    };
    let vocal_model = vocal_model
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| settings.vocal_separator_model.clone());
    let vocal_model = if vocal_model.trim().is_empty() {
        crate::settings::DEFAULT_VOCAL_SEPARATOR_MODEL.to_string()
    } else {
        vocal_model
    };
    let review_mode = if is_reuse {
        "skip".to_string()
    } else {
        crate::settings::normalize_slice_review_mode(
            review_mode
                .as_deref()
                .unwrap_or(settings.slice_review.mode.as_str()),
        )
    };
    let slice_method = if mode == "sliced" {
        "silence".to_string()
    } else {
        normalize_slice_method(slice_method.as_deref().unwrap_or("silence"))
    };

    // Seed resume info (job_dir filled when JOB_DIR= is printed, or from arg).
    set_resume_info(
        &train_state,
        TrainResumeInfo {
            input_dir: input_dir.clone(),
            speaker_name: speaker_name.clone(),
            input_mode: if is_reuse {
                "reuse".into()
            } else {
                mode.to_string()
            },
            job_dir: job_dir.clone().unwrap_or_default(),
            speed,
            vocal_separate: if is_reuse { false } else { vocal_separate },
            vocal_model: vocal_model.clone(),
            review_mode: review_mode.clone(),
            slice_method: slice_method.clone(),
            paused_for_review: false,
        },
    );

    std::thread::spawn(move || {
        let result = (|| -> Result<(Option<String>, bool, Option<String>), String> {
            let python = match resolve_python_exe(&settings) {
                Some(p) => p,
                None => {
                    return Err(format!(
                        "Python が見つかりません: {}",
                        settings.python_exe()
                    ));
                }
            };
            // Slice step needs pydub; latent encode uses soundfile (not torchcodec).
            crate::python_env::ensure_packages_best_effort(
                &python,
                "import pydub",
                &["pydub"],
            );
            crate::python_env::ensure_packages_best_effort(
                &python,
                "import soundfile",
                &["soundfile"],
            );
            if vocal_separate {
                crate::python_env::ensure_audio_separator(&python)?;
            }
            if mode == "raw" && slice_method == "silero" {
                crate::python_env::ensure_silero_vad(&python)?;
            }
            // Slice review / Auto Fix deps (best-effort).
            if !is_reuse
                && (review_mode != "skip" || settings.slice_review.auto_fix.enabled)
            {
                crate::python_env::ensure_packages_best_effort(
                    &python,
                    "import numpy, scipy, librosa, soundfile, pyloudnorm",
                    &[
                        "numpy",
                        "scipy",
                        "librosa",
                        "soundfile",
                        "pyloudnorm",
                    ],
                );
            }
            let python_str = python.display().to_string();
            let irodori_root = settings.irodori_root().to_string();
            let separator_model_dir = crate::studio_data_cache_dir()
                .join("audio-separator-models");
            let _ = std::fs::create_dir_all(&separator_model_dir);
            let review_model_cache = crate::studio_data_cache_dir().join("slice-review-models");
            let _ = std::fs::create_dir_all(&review_model_cache);
            let asr_dir = crate::asr::asr_model_dir();
            let _ = std::fs::create_dir_all(&asr_dir);

            // Write review config for the Python sidecar.
            let review_cfg_path = {
                let dir = std::env::temp_dir().join("irodori-studio");
                let _ = std::fs::create_dir_all(&dir);
                let p = dir.join(format!(
                    "slice_review_cfg_{}.json",
                    std::process::id()
                ));
                let review = &settings.slice_review;
                let aspects = &review.aspects;
                let th = &review.thresholds;
                let af = &review.auto_fix;
                let autofix_enabled = if is_reuse { false } else { af.enabled };
                let cfg = serde_json::json!({
                    "aspects": {
                        "A": aspects.a, "B": aspects.b, "C": aspects.c, "D": aspects.d,
                        "E": aspects.e, "F": aspects.f, "G": aspects.g, "H": aspects.h,
                        "I": aspects.i, "J": aspects.j,
                    },
                    "thresholds": {
                        "outlierZ": th.outlier_z,
                        "durationZ": th.duration_z,
                        "durationIqrMult": th.duration_iqr_mult,
                        "speedZ": th.speed_z,
                        "centroidZ": th.centroid_z,
                    },
                    "auto": {
                        "removePercent": review.auto_remove_percent.clamp(0.0, 90.0),
                        "keepMax": review.auto_keep_max,
                    },
                    "autoFix": {
                        "enabled": autofix_enabled,
                        "reverb": af.reverb,
                        "muffle": af.muffle,
                        "enhance": af.enhance,
                    }
                });
                std::fs::write(&p, cfg.to_string()).map_err(|e| e.to_string())?;
                p
            };

            let mut cmd = Command::new(&python);
            cmd.arg("-u")
                .arg(&pipeline)
                .arg("--irodori-root")
                .arg(&irodori_root)
                .arg("--python-exe")
                .arg(&python_str)
                .arg("--studio-python-dir")
                .arg(python_dir.display().to_string())
                .arg("--input-dir")
                .arg(&input_dir)
                .arg("--input-mode")
                .arg(mode)
                .arg("--speed")
                .arg(format!("{speed}"))
                .arg("--speaker-name")
                .arg(&speaker_name)
                .arg("--init-checkpoint")
                .arg(settings.checkpoint_path())
                .arg("--config")
                .arg(settings.train_config_rel())
                .arg("--outputs-root")
                .arg(settings.outputs_root())
                .arg("--vocal-model")
                .arg(&vocal_model)
                .arg("--separator-model-dir")
                .arg(separator_model_dir.display().to_string())
                .arg("--review-mode")
                .arg(&review_mode)
                .arg("--review-config-json")
                .arg(review_cfg_path.display().to_string())
                .arg("--review-model-cache-dir")
                .arg(review_model_cache.display().to_string())
                .arg("--asr-model-dir")
                .arg(asr_dir.display().to_string())
                .arg("--slice-method")
                .arg(&slice_method)
                .current_dir(&irodori_root)
                .env("IRODORI_ROOT", &irodori_root)
                .env("PYTHONPATH", &irodori_root)
                .env("PYTHONUNBUFFERED", "1")
                // Force UTF-8 on the pipe (and on every child the pipeline
                // spawns). Without this, Japanese Windows emits cp932 and the
                // marker lines (JOB_DIR= / REVIEW_READY=) become unreadable.
                .env("PYTHONIOENCODING", "utf-8")
                .env("PYTHONUTF8", "1")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if vocal_separate && !is_reuse {
                cmd.arg("--vocal-separate");
            }
            apply_ffmpeg_env(&mut cmd, &settings);

            if let Some(ref src) = reuse_from_job {
                cmd.arg("--reuse-from-job").arg(src);
            }

            if let Some(ref jd) = job_dir {
                if !jd.trim().is_empty() {
                    cmd.arg("--job-dir").arg(jd);
                }
            }

            #[cfg(windows)]
            {
                // CREATE_NEW_PROCESS_GROUP so cancel can signal the tree; CREATE_NO_WINDOW
                // avoids a console flash that steals focus from the Studio UI.
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                crate::python_env::hide_console_with(&mut cmd, CREATE_NEW_PROCESS_GROUP);
            }
            #[cfg(not(windows))]
            {
                crate::python_env::hide_console(&mut cmd);
            }

            let started_at = std::time::SystemTime::now();
            let mut child = cmd.spawn().map_err(|e| e.to_string())?;
            let pid = child.id();
            *train_state.child_pid.lock() = Some(pid);

            let stdout = child.stdout.take().ok_or("no stdout")?;
            let stderr = child.stderr.take().ok_or("no stderr")?;

            let app_out = app.clone();
            let resume_state = train_state.clone();
            let review_job_shared: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
            let review_out = review_job_shared.clone();
            let review_err = review_job_shared.clone();
            let resume_err = train_state.clone();
            let out_handle = std::thread::spawn(move || {
                let mut embed: Option<String> = None;
                let mut current_step = TrainProgressEvent {
                    step: 0,
                    total: 5,
                    name: String::new(),
                    fraction: 0.0,
                    detail: None,
                };
                for line in lossy_lines(stdout) {
                    if let Some(rest) = line.strip_prefix("EMBED_OK=") {
                        embed = Some(rest.to_string());
                    }
                    if let Some(jd) = extract_review_ready(&line) {
                        *review_out.lock() = Some(jd.clone());
                        if let Some(info) = resume_state.resume.lock().as_mut() {
                            info.job_dir = jd;
                            info.paused_for_review = true;
                            persist_resume_info(info);
                        }
                    }
                    if let Some(rest) = line
                        .strip_prefix("JOB_DIR=")
                        .or_else(|| line.strip_prefix("RESUME_JOB_DIR="))
                    {
                        if let Some(info) = resume_state.resume.lock().as_mut() {
                            info.job_dir = rest.to_string();
                            persist_resume_info(info);
                        }
                    }
                    if let Some((step, total, name)) = parse_step_line(&line) {
                        current_step = TrainProgressEvent {
                            step,
                            total,
                            name: name.clone(),
                            fraction: 0.0,
                            detail: None,
                        };
                        let _ = app_out.emit("train-progress", current_step.clone());
                    }
                    if let Some(mut prog) = parse_progress_line(&line) {
                        if prog.name.is_empty() {
                            prog.name = current_step.name.clone();
                        }
                        if prog.step == 0 {
                            prog.step = current_step.step;
                            prog.total = current_step.total;
                        }
                        current_step = prog.clone();
                        let _ = app_out.emit("train-progress", prog);
                        // Don't spam the log view with PROGRESS lines.
                        continue;
                    }
                    if line.starts_with("PROGRESS\t") {
                        continue;
                    }
                    let _ = app_out.emit("train-log", TrainLogEvent { line });
                }
                embed
            });

            let app_err = app.clone();
            let err_handle = std::thread::spawn(move || {
                for line in lossy_lines(stderr) {
                    if let Some(jd) = extract_review_ready(&line) {
                        *review_err.lock() = Some(jd.clone());
                        if let Some(info) = resume_err.resume.lock().as_mut() {
                            info.job_dir = jd;
                            info.paused_for_review = true;
                            persist_resume_info(info);
                        }
                    }
                    let _ = app_err.emit(
                        "train-log",
                        TrainLogEvent {
                            line: format!("[stderr] {line}"),
                        },
                    );
                }
            });

            let status = child.wait().map_err(|e| e.to_string())?;
            *train_state.child_pid.lock() = None;
            let embed = out_handle.join().ok().flatten();
            let _ = err_handle.join();
            let mut review_job = review_job_shared.lock().clone();
            if review_job.is_none() && embed.is_none() {
                let snapshot = train_state.resume.lock().clone();
                if let Some(info) = snapshot {
                    let found = pending_manual_review_dir(&info.job_dir, &review_mode)
                        .or_else(|| {
                            find_recent_paused_review_dir(
                                &irodori_root,
                                &info.speaker_name,
                                &review_mode,
                                started_at,
                            )
                        });
                    if let Some(jd) = found {
                        if let Some(cur) = train_state.resume.lock().as_mut() {
                            cur.job_dir = jd.clone();
                            cur.paused_for_review = true;
                            persist_resume_info(cur);
                        }
                        review_job = Some(jd);
                    }
                }
            }

            let cancelled = train_state.cancel_requested.load(Ordering::SeqCst);
            if cancelled {
                return Ok((None, true, None));
            }
            if let Some(jd) = review_job {
                return Ok((None, false, Some(jd)));
            }
            if !status.success() {
                return Err(format!("pipeline exited with {status}"));
            }
            if embed.is_none() {
                return Err(
                    "学習パイプラインは終了しましたが speaker embed がありません（スライスレビュー未完了の可能性があります）"
                        .into(),
                );
            }
            Ok((embed, false, None))
        })();

        train_state.running.store(false, Ordering::SeqCst);
        train_state.cancel_requested.store(false, Ordering::SeqCst);
        *train_state.child_pid.lock() = None;

        match result {
            Ok((embed, cancelled, review_job)) => {
                if cancelled {
                    let _ = app.emit(
                        "train-done",
                        TrainDoneEvent {
                            ok: false,
                            message: "学習を中断しました（完了済みステップから再開できます）".into(),
                            embed_path: None,
                            cancelled: true,
                            paused_for_review: false,
                            job_dir: None,
                        },
                    );
                } else if let Some(jd) = review_job {
                    let _ = app.emit(
                        "train-done",
                        TrainDoneEvent {
                            ok: true,
                            message: "スライスレビュー待ち".into(),
                            embed_path: None,
                            cancelled: false,
                            paused_for_review: true,
                            job_dir: Some(jd),
                        },
                    );
                } else {
                    // Successful finish — clear resume checkpoint.
                    clear_resume_info(&train_state);
                    let _ = app.emit(
                        "train-done",
                        TrainDoneEvent {
                            ok: true,
                            message: "training finished".into(),
                            embed_path: embed,
                            cancelled: false,
                            paused_for_review: false,
                            job_dir: None,
                        },
                    );
                }
            }
            Err(e) => {
                let _ = app.emit(
                    "train-done",
                    TrainDoneEvent {
                        ok: false,
                        message: e,
                        embed_path: None,
                        cancelled: false,
                        paused_for_review: false,
                        job_dir: None,
                    },
                );
            }
        }
    });

    Ok(())
}

pub fn run_blend(
    settings: &AppSettings,
    embed_a: &str,
    embed_b: &str,
    embed_c: Option<&str>,
    weight_a: f64,
    weight_b: f64,
    weight_c: f64,
    output_name: &str,
) -> Result<String, String> {
    let out_dir = std::path::Path::new(settings.outputs_root()).join("_blends");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let safe = crate::project::sanitize_name(output_name);
    let out_path = out_dir.join(format!("{safe}.speaker.safetensors"));
    run_blend_to(
        settings, embed_a, embed_b, embed_c, weight_a, weight_b, weight_c, &out_path,
    )
}

pub fn run_blend_to(
    settings: &AppSettings,
    embed_a: &str,
    embed_b: &str,
    embed_c: Option<&str>,
    weight_a: f64,
    weight_b: f64,
    weight_c: f64,
    out_path: &std::path::Path,
) -> Result<String, String> {
    let python_dir = studio_python_dir()?;
    let script = python_dir.join("blend_embeddings.py");
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let python = resolve_python_exe(settings).ok_or_else(|| {
        format!("Python が見つかりません: {}", settings.python_exe())
    })?;

    let mut cmd = Command::new(&python);
    cmd.arg("-u")
        .arg(&script)
        .arg("--embed-a")
        .arg(embed_a)
        .arg("--embed-b")
        .arg(embed_b)
        .arg("--weight-a")
        .arg(weight_a.to_string())
        .arg("--weight-b")
        .arg(weight_b.to_string())
        .arg("--weight-c")
        .arg(weight_c.to_string())
        .arg("--output")
        .arg(out_path);
    if let Some(c) = embed_c.filter(|s| !s.is_empty()) {
        cmd.arg("--embed-c").arg(c);
    }
    cmd.current_dir(settings.irodori_root());
    crate::python_env::hide_console(&mut cmd);
    let status = cmd.status().map_err(|e| e.to_string())?;

    if !status.success() {
        return Err(format!("blend failed: {status}"));
    }
    Ok(out_path.display().to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KatakanaHit {
    pub word: String,
    pub kana: Option<String>,
    pub start: usize,
    pub end: usize,
}

/// Run alkana_suggest.py; returns English-word → katakana candidates.
pub fn run_alkana_suggest(settings: &AppSettings, text: &str) -> Result<Vec<KatakanaHit>, String> {
    crate::python_env::ensure_alkana(settings)?;

    let python_dir = studio_python_dir()?;
    let script = python_dir.join("alkana_suggest.py");
    if !script.is_file() {
        return Err(format!("script missing: {}", script.display()));
    }

    let python = resolve_python_exe(settings).ok_or_else(|| {
        format!("Python が見つかりません: {}", settings.python_exe())
    })?;

    let mut child_cmd = Command::new(&python);
    child_cmd
        .arg("-u")
        .arg(&script)
        .current_dir(settings.irodori_root())
        // Windows CP932 既定だとカタカナ JSON が文字化けするため UTF-8 固定
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::python_env::hide_console(&mut child_cmd);
    let mut child = child_cmd.spawn().map_err(|e| e.to_string())?;

    {
        let stdin = child.stdin.as_mut().ok_or("stdin unavailable")?;
        let payload = serde_json::json!({ "text": text });
        stdin
            .write_all(payload.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
    }

    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("alkana_suggest failed: {err}"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.trim()).map_err(|e| {
        format!("alkana_suggest JSON parse error: {e}; out={}", stdout.trim())
    })
}

fn slice_review_dir(job_dir: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(job_dir.trim());
    if !p.is_dir() {
        return Err(format!("job dir not found: {}", p.display()));
    }
    Ok(p.join("slice_review"))
}

pub fn load_slice_review_metrics(job_dir: &str) -> Result<serde_json::Value, String> {
    let path = slice_review_dir(job_dir)?.join("metrics.json");
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn load_slice_review_exclusions(job_dir: &str) -> Result<serde_json::Value, String> {
    let path = slice_review_dir(job_dir)?.join("exclusions.json");
    if !path.is_file() {
        return Ok(serde_json::json!({}));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn load_slice_review_log(job_dir: &str) -> Result<serde_json::Value, String> {
    let path = slice_review_dir(job_dir)?.join("review_log.json");
    if !path.is_file() {
        return Ok(serde_json::json!({}));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn load_slice_autofix_log(job_dir: &str) -> Result<serde_json::Value, String> {
    let path = slice_review_dir(job_dir)?.join("autofix_log.json");
    if !path.is_file() {
        return Ok(serde_json::json!({}));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn dir_has_wav(dir: &PathBuf) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().any(|e| {
        e.path()
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("wav"))
            .unwrap_or(false)
    })
}

fn copy_wavs(src: &PathBuf, dest: &PathBuf) -> Result<u64, String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut n = 0u64;
    let rd = std::fs::read_dir(src).map_err(|e| e.to_string())?;
    for ent in rd.flatten() {
        let p = ent.path();
        let is_wav = p
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("wav"))
            .unwrap_or(false);
        if !is_wav {
            continue;
        }
        let Some(name) = p.file_name() else { continue };
        std::fs::copy(&p, dest.join(name)).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

fn materialize_job_sliced(job_dir: &PathBuf) -> Result<PathBuf, String> {
    let dest = job_dir.join("sliced");
    if dest.is_dir() && dir_has_wav(&dest) {
        return Ok(dest);
    }
    let metrics = job_dir.join("slice_review").join("metrics.json");
    if metrics.is_file() {
        if let Ok(text) = std::fs::read_to_string(&metrics) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(path) = val
                    .get("slices")
                    .and_then(|s| s.as_array())
                    .and_then(|a| a.first())
                    .and_then(|r| r.get("path"))
                    .and_then(|p| p.as_str())
                {
                    if let Some(parent) = PathBuf::from(path).parent() {
                        if parent.is_dir() && dir_has_wav(&parent.to_path_buf()) {
                            let n = copy_wavs(&parent.to_path_buf(), &dest)?;
                            if n > 0 {
                                return Ok(dest);
                            }
                        }
                    }
                }
            }
        }
    }
    Err("sliced wavs not found (job/sliced が空です)".into())
}

fn write_review_cfg(settings: &AppSettings) -> Result<PathBuf, String> {
    let dir = std::env::temp_dir().join("irodori-studio");
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join(format!("slice_review_cfg_{}.json", std::process::id()));
    let review = &settings.slice_review;
    let aspects = &review.aspects;
    let th = &review.thresholds;
    let af = &review.auto_fix;
    let cfg = serde_json::json!({
        "aspects": {
            "A": aspects.a, "B": aspects.b, "C": aspects.c, "D": aspects.d,
            "E": aspects.e, "F": aspects.f, "G": aspects.g, "H": aspects.h,
            "I": aspects.i, "J": aspects.j,
        },
        "thresholds": {
            "outlierZ": th.outlier_z,
            "durationZ": th.duration_z,
            "durationIqrMult": th.duration_iqr_mult,
            "speedZ": th.speed_z,
            "centroidZ": th.centroid_z,
        },
        "auto": {
            "removePercent": review.auto_remove_percent.clamp(0.0, 90.0),
            "keepMax": review.auto_keep_max,
        },
        "autoFix": {
            "enabled": true,
            "reverb": af.reverb,
            "muffle": af.muffle,
            "enhance": af.enhance,
        }
    });
    std::fs::write(&p, cfg.to_string()).map_err(|e| e.to_string())?;
    Ok(p)
}

fn run_python_script(
    python: &PathBuf,
    script: &PathBuf,
    args: &[&str],
    cwd: &str,
) -> Result<(), String> {
    let mut cmd = Command::new(python);
    cmd.arg("-u").arg(script);
    for a in args {
        cmd.arg(a);
    }
    cmd.current_dir(cwd)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env("PYTHONUNBUFFERED", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::python_env::hide_console(&mut cmd);
    let output = cmd
        .output()
        .map_err(|e| format!("{} 起動失敗: {e}", script.display()))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let out = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "{} が失敗しました: {err} {out}",
            script
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("python")
        ));
    }
    Ok(())
}

/// Apply Auto Fix from SliceReviewView, then recompute metrics.
/// Preserves `slice_review/exclusions.json` (flags / exclusions) across the run.
pub fn run_slice_autofix(
    job_dir: &str,
    settings: &AppSettings,
) -> Result<serde_json::Value, String> {
    let root = PathBuf::from(job_dir.trim());
    if !root.is_dir() {
        return Err(format!("job dir not found: {}", root.display()));
    }
    let python = resolve_python_exe(settings).ok_or_else(|| {
        format!("Python が見つかりません: {}", settings.python_exe())
    })?;
    crate::python_env::ensure_packages_best_effort(
        &python,
        "import numpy, scipy, librosa, soundfile, pyloudnorm",
        &["numpy", "scipy", "librosa", "soundfile", "pyloudnorm"],
    );
    let py_dir = crate::settings::studio_python_dir()?;
    let sliced = materialize_job_sliced(&root)?;
    let backup = root.join("sliced_pre_autofix");
    let review_dir = root.join("slice_review");
    std::fs::create_dir_all(&review_dir).map_err(|e| e.to_string())?;
    let excl_path = review_dir.join("exclusions.json");
    let excl_snap = review_dir.join("exclusions.pre_autofix_snap.json");
    if excl_path.is_file() {
        std::fs::copy(&excl_path, &excl_snap).map_err(|e| {
            format!("フラグ保存の退避に失敗: {} ({e})", excl_path.display())
        })?;
    }
    let log_path = review_dir.join("autofix_log.json");
    let cfg = write_review_cfg(settings)?;
    let autofix_py = py_dir.join("preprocess_autofix.py");
    let sliced_s = sliced.display().to_string();
    let backup_s = backup.display().to_string();
    let log_s = log_path.display().to_string();
    let cfg_s = cfg.display().to_string();
    let py_result = (|| -> Result<(), String> {
        run_python_script(
            &python,
            &autofix_py,
            &[
                "--sliced-dir",
                &sliced_s,
                "--backup-dir",
                &backup_s,
                "--out-log",
                &log_s,
                "--config-json",
                &cfg_s,
            ],
            settings.irodori_root(),
        )?;
        let metrics_py = py_dir.join("slice_review_metrics.py");
        let review_s = review_dir.display().to_string();
        run_python_script(
            &python,
            &metrics_py,
            &[
                "--sliced-dir",
                &sliced_s,
                "--out-dir",
                &review_s,
                "--config-json",
                &cfg_s,
                "--force",
            ],
            settings.irodori_root(),
        )?;
        Ok(())
    })();
    // Always restore flags even if Python failed mid-way.
    if excl_snap.is_file() {
        let _ = std::fs::copy(&excl_snap, &excl_path);
        let _ = std::fs::remove_file(&excl_snap);
    }
    py_result?;
    let _ = std::fs::write(root.join(".done_autofix"), b"");
    load_slice_autofix_log(job_dir)
}

pub fn save_slice_review_exclusions(
    job_dir: &str,
    exclusions: serde_json::Value,
) -> Result<(), String> {
    let dir = slice_review_dir(job_dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("exclusions.json");
    let text = serde_json::to_string_pretty(&exclusions).map_err(|e| e.to_string())?;
    std::fs::write(&path, text + "\n").map_err(|e| e.to_string())?;

    // Also refresh review_log counts for manual sessions.
    let mut by_aspect: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    let mut excluded_count = 0u64;
    if let Some(obj) = exclusions.as_object() {
        for (_k, v) in obj {
            if v.get("excluded").and_then(|x| x.as_bool()).unwrap_or(false) {
                excluded_count += 1;
                if let Some(arr) = v.get("aspects").and_then(|a| a.as_array()) {
                    for a in arr {
                        if let Some(s) = a.as_str() {
                            let n = by_aspect
                                .get(s)
                                .and_then(|x| x.as_u64())
                                .unwrap_or(0)
                                + 1;
                            by_aspect.insert(s.to_string(), serde_json::json!(n));
                        }
                    }
                }
            }
        }
    }
    let log = serde_json::json!({
        "mode": "manual",
        "excludedCount": excluded_count,
        "byAspect": by_aspect,
    });
    let _ = std::fs::write(
        dir.join("review_log.json"),
        serde_json::to_string_pretty(&log).unwrap_or_default() + "\n",
    );
    Ok(())
}

/// Restore pre-Auto-Fix backups for slices the user turned Auto Fix OFF.
fn apply_autofix_reverts(root: &PathBuf) -> Result<u64, String> {
    let review = root.join("slice_review");
    let excl_path = review.join("exclusions.json");
    let log_path = review.join("autofix_log.json");
    if !excl_path.is_file() || !log_path.is_file() {
        return Ok(0);
    }
    let exclusions: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&excl_path).map_err(|e| e.to_string())?,
    )
    .unwrap_or(serde_json::json!({}));
    let log: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&log_path).map_err(|e| e.to_string())?,
    )
    .unwrap_or(serde_json::json!({}));
    let backup_dir = log
        .get("backupDir")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| root.join("sliced_pre_autofix"));
    let sliced_dir = log
        .get("slicedDir")
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| root.join("sliced"));
    let files = log.get("files").and_then(|v| v.as_object());
    let Some(excl_obj) = exclusions.as_object() else {
        return Ok(0);
    };
    let mut reverted: Vec<String> = Vec::new();
    for (name, meta) in excl_obj {
        let off = meta
            .get("autoFixOff")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !off {
            continue;
        }
        let changed = files
            .and_then(|m| m.get(name))
            .and_then(|f| f.get("changed"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !changed {
            continue;
        }
        let src = backup_dir.join(name);
        let dest = sliced_dir.join(name);
        if !src.is_file() {
            continue;
        }
        std::fs::copy(&src, &dest).map_err(|e| {
            format!("Auto Fix 処理前の復元に失敗: {} ({e})", src.display())
        })?;
        reverted.push(name.clone());
    }
    let n = reverted.len() as u64;
    let _ = std::fs::write(
        review.join("autofix_reverts.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "count": n,
            "files": reverted,
        }))
        .unwrap_or_default()
            + "\n",
    );
    Ok(n)
}

/// Mark review done and invalidate dataset/manifest so they rebuild with exclusions.
pub fn complete_slice_review(job_dir: &str) -> Result<u64, String> {
    let root = PathBuf::from(job_dir.trim());
    if !root.is_dir() {
        return Err(format!("job dir not found: {}", root.display()));
    }
    let reverted = apply_autofix_reverts(&root)?;
    let review_dir = root.join("slice_review");
    std::fs::create_dir_all(&review_dir).map_err(|e| e.to_string())?;
    std::fs::write(root.join(".done_review"), b"").map_err(|e| e.to_string())?;
    // Force dataset + latent rebuild with updated exclusions.
    let _ = std::fs::remove_file(root.join(".done_dataset"));
    let _ = std::fs::remove_file(root.join(".done_prepare_manifest"));
    Ok(reverted)
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainReuseJobInfo {
    pub job_dir: String,
    pub speaker_name: String,
    pub sliced_dir: String,
    /// job_sliced | source_paths | override | none
    pub sliced_from: String,
    pub sliced_dir_usable: bool,
    pub has_exclusions: bool,
}

fn dir_has_wavs(path: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(path) else {
        return false;
    };
    entries.flatten().any(|e| {
        e.path()
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("wav"))
    })
}

fn source_paths_string(root: &Path, key: &str) -> Option<String> {
    let path = root.join("source_paths.json");
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn merge_source_paths_file(root: &Path, patch: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let path = root.join("source_paths.json");
    let mut data: serde_json::Map<String, serde_json::Value> = if path.is_file() {
        let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
        serde_json::from_str(&text).unwrap_or_else(|_| serde_json::Map::new())
    } else {
        serde_json::Map::new()
    };
    for (k, v) in patch {
        data.insert(k.clone(), v.clone());
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&serde_json::Value::Object(data))
            .map_err(|e| e.to_string())?
            + "\n",
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn inspect_train_reuse_job(
    job_dir: &str,
    sliced_override: Option<&str>,
) -> Result<TrainReuseJobInfo, String> {
    let root = PathBuf::from(job_dir.trim());
    if !root.is_dir() {
        return Err("ジョブフォルダが見つかりません".into());
    }
    let job_dir_s = root.to_string_lossy().into_owned();
    let name = root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let speaker = source_paths_string(&root, "speakerName")
        .unwrap_or_else(|| speaker_from_job_dir_name(&name));
    let exclusions = root.join("slice_review").join("exclusions.json");
    let has_exclusions = exclusions.is_file();

    if let Some(ov) = sliced_override.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(ov.trim());
        let usable = dir_has_wavs(&p);
        return Ok(TrainReuseJobInfo {
            job_dir: job_dir_s,
            speaker_name: speaker,
            sliced_dir: ov.trim().to_string(),
            sliced_from: if usable {
                "override".into()
            } else {
                "none".into()
            },
            sliced_dir_usable: usable,
            has_exclusions,
        });
    }

    let job_sliced = root.join("sliced");
    if dir_has_wavs(&job_sliced) {
        return Ok(TrainReuseJobInfo {
            job_dir: job_dir_s,
            speaker_name: speaker,
            sliced_dir: job_sliced.to_string_lossy().into_owned(),
            sliced_from: "job_sliced".into(),
            sliced_dir_usable: true,
            has_exclusions,
        });
    }

    if let Some(mem) = source_paths_string(&root, "slicedDir") {
        let p = PathBuf::from(&mem);
        if dir_has_wavs(&p) {
            return Ok(TrainReuseJobInfo {
                job_dir: job_dir_s,
                speaker_name: speaker,
                sliced_dir: mem,
                sliced_from: "source_paths".into(),
                sliced_dir_usable: true,
                has_exclusions,
            });
        }
        return Ok(TrainReuseJobInfo {
            job_dir: job_dir_s,
            speaker_name: speaker,
            sliced_dir: mem,
            sliced_from: "source_paths".into(),
            sliced_dir_usable: false,
            has_exclusions,
        });
    }

    Ok(TrainReuseJobInfo {
        job_dir: job_dir_s,
        speaker_name: speaker,
        sliced_dir: String::new(),
        sliced_from: "none".into(),
        sliced_dir_usable: false,
        has_exclusions,
    })
}

pub fn patch_train_job_source_paths(
    job_dir: &str,
    sliced_dir: &str,
    speaker_name: Option<&str>,
) -> Result<(), String> {
    let root = PathBuf::from(job_dir.trim());
    if !root.is_dir() {
        return Err("ジョブフォルダが見つかりません".into());
    }
    let mut patch = serde_json::Map::new();
    patch.insert(
        "slicedDir".into(),
        serde_json::Value::String(sliced_dir.trim().to_string()),
    );
    if let Some(sp) = speaker_name.filter(|s| !s.trim().is_empty()) {
        patch.insert(
            "speakerName".into(),
            serde_json::Value::String(sp.trim().to_string()),
        );
    }
    merge_source_paths_file(&root, &patch)
}

