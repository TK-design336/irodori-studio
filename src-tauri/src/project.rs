use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

fn default_multi_generate_mode() -> String {
    "candidates".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplingParams {
    pub num_steps: u32,
    pub num_candidates: u32,
    #[serde(default = "default_multi_generate_mode")]
    pub multi_generate_mode: String,
    pub seed: Option<i64>,
    pub seconds: Option<f64>,
    pub duration_scale: f64,
    pub t_schedule_mode: String,
    pub sway_coeff: f64,
    pub cfg_guidance_mode: String,
    pub cfg_scale_text: f64,
    pub cfg_scale_speaker: f64,
    /// v5: voice caption CFG (default 3 when absent).
    #[serde(default)]
    pub cfg_scale_voice: Option<f64>,
    /// v5: style caption CFG (default 5 when absent).
    #[serde(default)]
    pub cfg_scale_style: Option<f64>,
    /// v5: inline tag CFG (default 5 when absent).
    #[serde(default)]
    pub cfg_scale_tag: Option<f64>,
}

impl Default for SamplingParams {
    fn default() -> Self {
        Self {
            num_steps: 40,
            num_candidates: 1,
            multi_generate_mode: default_multi_generate_mode(),
            seed: None,
            seconds: None,
            duration_scale: 1.0,
            t_schedule_mode: "linear".into(),
            sway_coeff: -1.0,
            cfg_guidance_mode: "independent".into(),
            cfg_scale_text: 3.0,
            cfg_scale_speaker: 5.0,
            cfg_scale_voice: Some(3.0),
            cfg_scale_style: Some(5.0),
            cfg_scale_tag: Some(5.0),
        }
    }
}

/// Per-clip trim / pad / fade for concat and playback (0 = off / auto).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ClipEdit {
    #[serde(default)]
    pub trim_start_sec: f64,
    /// 0 = through end of file.
    #[serde(default)]
    pub trim_end_sec: f64,
    #[serde(default)]
    pub pre_pad_sec: f64,
    #[serde(default)]
    pub post_pad_sec: f64,
    #[serde(default)]
    pub fade_in_sec: f64,
    #[serde(default)]
    pub fade_out_sec: f64,
}

impl ClipEdit {
    pub fn is_identity(&self) -> bool {
        self.trim_start_sec.abs() < 0.001
            && self.trim_end_sec.abs() < 0.001
            && self.pre_pad_sec.abs() < 0.001
            && self.post_pad_sec.abs() < 0.001
            && self.fade_in_sec.abs() < 0.001
            && self.fade_out_sec.abs() < 0.001
    }

    pub fn clamped(&self) -> Self {
        fn nz(x: f64) -> f64 {
            if x.is_finite() { x.max(0.0) } else { 0.0 }
        }
        Self {
            trim_start_sec: nz(self.trim_start_sec),
            trim_end_sec: nz(self.trim_end_sec),
            pre_pad_sec: nz(self.pre_pad_sec),
            post_pad_sec: nz(self.post_pad_sec),
            fade_in_sec: nz(self.fade_in_sec),
            fade_out_sec: nz(self.fade_out_sec),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineVariant {
    pub id: String,
    pub seed: i64,
    pub wav_path: String,
    #[serde(default)]
    pub clip_edit: Option<ClipEdit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_speaker_embed_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_cfg_scale_caption: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_voice_caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_style_caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_sampling: Option<SamplingParams>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppliedReading {
    pub id: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub surface: String,
    pub reading: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectLine {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub readings: Vec<AppliedReading>,
    pub speaker_name: String,
    pub speaker_embed_path: String,
    pub sampling: SamplingParams,
    pub wav_path: Option<String>,
    #[serde(default)]
    pub variants: Vec<LineVariant>,
    #[serde(default)]
    pub generated_text: Option<String>,
    #[serde(default)]
    pub generated_speaker_embed_path: Option<String>,
    /// Snapshot of sampling used for the current wav_path.
    #[serde(default)]
    pub generated_sampling: Option<SamplingParams>,
    /// v4: style caption paired with a non-caption speaker (embedding / ref).
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub generated_caption: Option<String>,
    /// v4: CFG scale for line caption (default 0.75 when absent).
    #[serde(default)]
    pub cfg_scale_caption: Option<f64>,
    #[serde(default)]
    pub generated_cfg_scale_caption: Option<f64>,
    /// v5: voice caption override for caption speakers.
    #[serde(default)]
    pub voice_caption: Option<String>,
    #[serde(default)]
    pub generated_voice_caption: Option<String>,
    /// v5: style / delivery caption.
    #[serde(default)]
    pub style_caption: Option<String>,
    #[serde(default)]
    pub generated_style_caption: Option<String>,
    pub volume: f64,
    pub speed: f64,
    /// Pitch shift in semitones. Missing in old projects → 0 (unchanged).
    #[serde(default)]
    pub pitch: f64,
    /// Post-generation tone / denoise. Missing in old projects → all off.
    #[serde(default)]
    pub audio_fx: AudioFx,
    #[serde(default)]
    pub clip_edit: Option<ClipEdit>,
    /// Excluded from sequential playback (UI greys the row out).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFx {
    #[serde(default)]
    pub highpass: f64,
    #[serde(default)]
    pub muffle: f64,
    #[serde(default)]
    pub clarity: f64,
    #[serde(default)]
    pub air: f64,
    #[serde(default)]
    pub flatten: f64,
    #[serde(default)]
    pub deesser: f64,
    #[serde(default)]
    pub denoise: f64,
}

impl Default for AudioFx {
    fn default() -> Self {
        Self {
            highpass: 0.0,
            muffle: 0.0,
            clarity: 0.0,
            air: 0.0,
            flatten: 0.0,
            deesser: 0.0,
            denoise: 0.0,
        }
    }
}

fn clamp01(x: f64) -> f64 {
    if x.is_finite() {
        x.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

impl AudioFx {
    pub fn is_identity(&self) -> bool {
        self.highpass.abs() < 0.001
            && self.muffle.abs() < 0.001
            && self.clarity.abs() < 0.001
            && self.air.abs() < 0.001
            && self.flatten.abs() < 0.001
            && self.deesser.abs() < 0.001
            && self.denoise.abs() < 0.001
    }

    pub fn clamped(&self) -> Self {
        Self {
            highpass: clamp01(self.highpass),
            muffle: clamp01(self.muffle),
            clarity: clamp01(self.clarity),
            air: clamp01(self.air),
            flatten: clamp01(self.flatten),
            deesser: clamp01(self.deesser),
            denoise: clamp01(self.denoise),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub name: String,
    pub created_at: String,
    pub lines: Vec<ProjectLine>,
    pub default_sampling: SamplingParams,
}

pub fn project_dir(projects_root: &str, name: &str) -> PathBuf {
    Path::new(projects_root).join(sanitize_name(name))
}

pub fn project_json_path(projects_root: &str, name: &str) -> PathBuf {
    project_dir(projects_root, name).join("project.json")
}

pub fn sanitize_name(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars() {
        if r#"<>:"/\|?*"#.contains(ch) || ch.is_control() {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        "untitled".into()
    } else {
        trimmed
    }
}

pub fn save_project(projects_root: &str, project: &Project) -> Result<String, String> {
    let dir = project_dir(projects_root, &project.name);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("project.json");
    let text = serde_json::to_string_pretty(project).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| e.to_string())?;
    Ok(dir.display().to_string())
}

/// Move the on-disk project folder when the sanitized directory name changes.
/// Caller should then `save_project` with the updated `Project.name`.
pub fn rename_project_dir(
    projects_root: &str,
    old_name: &str,
    new_name: &str,
) -> Result<(), String> {
    let new_name = new_name.trim();
    if new_name.is_empty() {
        return Err("プロジェクト名を入力してください".into());
    }

    let old_dir = project_dir(projects_root, old_name);
    let new_dir = project_dir(projects_root, new_name);
    if old_dir == new_dir {
        return Ok(());
    }
    if new_dir.exists() {
        return Err("同名のプロジェクトが既に存在します".into());
    }
    if old_dir.is_dir() {
        fs::rename(&old_dir, &new_dir).map_err(|e| format!("リネーム失敗: {e}"))?;
    }
    Ok(())
}

pub fn load_project(projects_root: &str, name: &str) -> Result<Project, String> {
    let path = project_json_path(projects_root, name);
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListEntry {
    pub name: String,
    /// Unix epoch milliseconds from project.json mtime (0 if unavailable).
    pub updated_at_ms: u64,
}

pub fn list_projects(projects_root: &str) -> Result<Vec<ProjectListEntry>, String> {
    let root = Path::new(projects_root);
    if !root.is_dir() {
        return Ok(vec![]);
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let json = path.join("project.json");
        if path.is_dir() && json.is_file() {
            let updated_at_ms = fs::metadata(&json)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            entries.push(ProjectListEntry {
                name: entry.file_name().to_string_lossy().to_string(),
                updated_at_ms,
            });
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// Move the on-disk project folder to the OS recycle bin/trash.
pub fn delete_project(projects_root: &str, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("プロジェクト名を入力してください".into());
    }

    let root = Path::new(projects_root);
    let dir = project_dir(projects_root, name);
    if !dir.join("project.json").is_file() {
        return Err("プロジェクトが見つかりません".into());
    }

    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("プロジェクトフォルダの確認に失敗: {e}"))?;
    let dir_canon = dir
        .canonicalize()
        .map_err(|e| format!("プロジェクトフォルダの確認に失敗: {e}"))?;
    if dir_canon == root_canon || !dir_canon.starts_with(&root_canon) {
        return Err("プロジェクトのパスが不正です".into());
    }

    trash::delete(&dir_canon).map_err(|e| format!("削除失敗: {e}"))?;
    Ok(())
}
