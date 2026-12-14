//! Configuration system for sandboxWM.
//!
//! Primary layout: a single `config.toml` (with optional `include = [...]`),
//! plus full backward compatibility with legacy `*.conf` directories.
//!
//! Search order:
//! 1. Explicit `--config <path>` CLI override
//! 2. `$SANDBOXWM_CONFIG` (file or directory)
//! 3. `$XDG_CONFIG_HOME/sandboxWM/config.toml` (or legacy `*.conf` in that dir)
//! 4. `~/.config/sandboxWM/config.toml` (or legacy `*.conf` in that dir)
//! 5. `./config/config.toml` (or legacy `*.conf` in `./config/`)
//! 6. `/etc/xdg/sandboxWM/config.toml`
//! 7. `/usr/share/sandboxWM/config.toml`
//! 8. `/usr/local/share/sandboxWM/config.toml`

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

static CONFIG_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_config_override(path: PathBuf) {
    let _ = CONFIG_OVERRIDE.set(path);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigSource {
    File(PathBuf),
    LegacyDir(PathBuf),
}

impl ConfigSource {
    pub fn display_path(&self) -> &Path {
        match self {
            Self::File(p) | Self::LegacyDir(p) => p,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConfigLoadReport {
    pub source: Option<ConfigSource>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

/// Root configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,
    pub general: GeneralConfig,
    pub env: HashMap<String, String>,
    pub cursor: CursorConfig,
    pub layout: LayoutConfig,
    pub gpu: Option<PathBuf>,
    pub physics: PhysicsConfig,
    pub controls: ControlsConfig,
    pub gravity_modes: GravityModesConfig,
    pub drawing: DrawingConfig,
    pub materials: MaterialsConfig,
    pub joints: JointsConfig,
    pub soft_body: SoftBodyConfig,
    pub slicing: SlicingConfig,
    pub session: SessionConfig,
    pub window_props: WindowPropsConfig,
    #[serde(alias = "appearance")]
    pub rendering: RenderingConfig,
    pub workspaces: WorkspacesConfig,
    pub input: InputConfig,
    pub binds: Vec<CommandBinding>,
    pub window_rules: Vec<WindowRule>,
    pub floating_apps: Vec<String>,
    pub startup: StartupConfig,
    pub outputs: HashMap<String, OutputConfig>,
    #[serde(skip)]
    pub controls_present: bool,
    #[serde(skip)]
    pub warnings: Vec<String>,
}

impl Config {
    pub fn load() -> Self {
        match Self::find_config_source() {
            Some(source) => match Self::load_from_source(&source, false) {
                Ok(cfg) => {
                    for w in &cfg.warnings {
                        eprintln!("[config] warning: {w}");
                    }
                    println!("[config] loaded from {}", source.display_path().display());
                    cfg
                }
                Err(e) => {
                    eprintln!(
                        "[config] failed to load {}: {e} — using defaults",
                        source.display_path().display()
                    );
                    Self::default()
                }
            },
            None => {
                println!("[config] no config file found — using defaults");
                Self::default()
            }
        }
    }

    pub fn reload() -> Result<Self, Box<dyn std::error::Error>> {
        let source = Self::find_config_source().ok_or("configuration file or directory not found")?;
        Self::load_from_source(&source, true)
    }

    pub fn check() -> ConfigLoadReport {
        let Some(source) = Self::find_config_source() else {
            return ConfigLoadReport {
                source: None,
                warnings: vec!["no configuration file found; defaults would be used".into()],
                errors: Vec::new(),
            };
        };
        match Self::load_from_source(&source, true) {
            Ok(cfg) => {
                let mut warnings = cfg.warnings.clone();
                warnings.extend(cfg.validate_semantics());
                ConfigLoadReport {
                    source: Some(source),
                    warnings,
                    errors: Vec::new(),
                }
            }
            Err(e) => ConfigLoadReport {
                source: Some(source),
                warnings: Vec::new(),
                errors: vec![e.to_string()],
            },
        }
    }

    pub fn load_from_dir(dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        Self::read_dir(dir, false)
    }

    pub fn read_dir(dir: &Path, strict: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("conf")
            })
            .collect();
        files.sort();

        let mut merged = toml::Table::new();
        let mut warnings = Vec::new();
        for path in &files {
            let text = std::fs::read_to_string(path)?;
            match text.parse::<toml::Table>() {
                Ok(table) => merge_tables(&mut merged, table),
                Err(e) if strict => return Err(format!("{}: {e}", path.display()).into()),
                Err(e) => {
                    let msg = format!("{}: {e}", path.display());
                    eprintln!("[config] skipped {msg}");
                    warnings.push(format!("skipped invalid file {msg}"));
                }
            }
        }
        Self::from_merged_table(merged, warnings)
    }

    pub fn load_from_file(path: &Path, strict: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let mut merged = toml::Table::new();
        let mut visited = HashSet::new();
        let mut warnings = Vec::new();
        load_toml_recursive(path, &mut visited, &mut merged, strict, &mut warnings)?;
        Self::from_merged_table(merged, warnings)
    }

    fn load_from_source(
        source: &ConfigSource,
        strict: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        match source {
            ConfigSource::File(p) => Self::load_from_file(p, strict),
            ConfigSource::LegacyDir(d) => {
                static WARNED: OnceLock<()> = OnceLock::new();
                if WARNED.set(()).is_ok() {
                    eprintln!(
                        "[config] legacy *.conf directory {} loaded; consider migrating to config.toml",
                        d.display()
                    );
                }
                Self::read_dir(d, strict)
            }
        }
    }

    fn from_merged_table(
        mut merged: toml::Table,
        mut warnings: Vec<String>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let controls_present = merged.contains_key("controls");
        collect_unknown_keys(&merged, &mut warnings);
        normalize_toml_table(&mut merged);
        let mut cfg: Config = toml::Value::Table(merged).try_into()?;
        cfg.controls_present = controls_present;
        cfg.warnings = warnings;
        cfg.sanitize();
        cfg.warnings.extend(cfg.validate_semantics());
        Ok(cfg)
    }

    /// Validates semantic fields (colors, keybindings, output modes, etc.).
    pub fn validate_semantics(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        for (name, color) in [
            ("appearance.background", &self.rendering.background),
            ("appearance.border_color", &self.rendering.border_color),
            ("appearance.border_active_color", &self.rendering.border_active_color),
            ("appearance.border_floating_color", &self.rendering.border_floating_color),
            ("physics.floor_color", &self.physics.floor_color),
            ("physics.drawing.preview_color", &self.drawing.preview_color),
            ("physics.materials.steel.color", &self.materials.steel.color),
            ("physics.materials.glue.color", &self.materials.glue.color),
            ("physics.materials.trampoline.color", &self.materials.trampoline.color),
            ("physics.materials.rope.color", &self.materials.rope.color),
            ("physics.joints.spring.color", &self.joints.spring.color),
        ] {
            if !is_valid_color(color) {
                warnings.push(format!("invalid hex color at '{name}': {color:?}"));
            }
        }
        for b in &self.binds {
            if !is_valid_binding_syntax(&b.key) {
                warnings.push(format!("invalid keybinding syntax: {:?}", b.key));
            }
            if b.exec.as_ref().is_none_or(|s| s.trim().is_empty()) && b.action.is_none() {
                warnings.push(format!(
                    "bind {:?} has neither 'exec' nor 'action'",
                    b.key
                ));
            }
        }
        for (out_name, out) in &self.outputs {
            if out.mode != "preferred" && !out.mode.is_empty() && !is_valid_mode_str(&out.mode) {
                warnings.push(format!(
                    "outputs.{out_name}.mode {:?} should be 'preferred' or 'WxH[@Hz]'",
                    out.mode
                ));
            }
            if parse_transform(&out.transform).is_none() {
                warnings.push(format!(
                    "outputs.{out_name}.transform {:?} is unknown",
                    out.transform
                ));
            }
        }
        warnings
    }

    /// Cleans/clamps numeric ranges so invalid floats can never poison rapier2d or Smithay.
    pub fn sanitize(&mut self) {
        if let Some(gpu) = self.general.gpu.clone()
            && self.gpu.is_none()
        {
            self.gpu = Some(gpu);
        }
        let p = &mut self.physics;
        let pd = PhysicsConfig::default();
        if !(p.zoom_min.is_finite() && p.zoom_min > 0.0) {
            p.zoom_min = pd.zoom_min;
        }
        if !(p.zoom_max.is_finite() && p.zoom_max > 0.0) {
            p.zoom_max = pd.zoom_max;
        }
        if p.zoom_min > p.zoom_max {
            std::mem::swap(&mut p.zoom_min, &mut p.zoom_max);
        }
        if !(p.physics_dt.is_finite() && p.physics_dt > 0.0) {
            p.physics_dt = pd.physics_dt;
        }
        if !(p.gravity_y.is_finite()) {
            p.gravity_y = pd.gravity_y;
        }
        if !(p.floor_half_w.is_finite() && p.floor_half_w > 0.0) {
            p.floor_half_w = pd.floor_half_w;
        }
        if !(p.floor_half_h.is_finite() && p.floor_half_h > 0.0) {
            p.floor_half_h = pd.floor_half_h;
        }
        if !(p.density.is_finite() && p.density > 0.0) {
            p.density = pd.density;
        }
        if !(p.linear_damping.is_finite() && p.linear_damping >= 0.0) {
            p.linear_damping = pd.linear_damping;
        }
        if !(p.angular_damping.is_finite() && p.angular_damping >= 0.0) {
            p.angular_damping = pd.angular_damping;
        }
        if !(p.friction.is_finite() && p.friction >= 0.0) {
            p.friction = pd.friction;
        }
        if !(p.restitution.is_finite() && p.restitution >= 0.0) {
            p.restitution = pd.restitution;
        }
        if !(p.max_drag_speed.is_finite() && p.max_drag_speed >= 0.0) {
            p.max_drag_speed = pd.max_drag_speed;
        }
        if !p.spin_rate.is_finite() {
            p.spin_rate = pd.spin_rate;
        }
        if !(p.camera_step.is_finite() && p.camera_step >= 0.0) {
            p.camera_step = pd.camera_step;
        }
        if !p.camera_lerp.is_finite() {
            p.camera_lerp = pd.camera_lerp;
        }
        p.camera_lerp = p.camera_lerp.clamp(0.01, 1.0);
        if p.floor_y.is_some_and(|y| !y.is_finite()) {
            p.floor_y = None;
        }

        // Gravity modes, materials, joints, softbody, slicing
        if !(self.gravity_modes.freeze_transition_secs.is_finite()
            && self.gravity_modes.freeze_transition_secs >= 0.0)
        {
            self.gravity_modes.freeze_transition_secs =
                GravityModesConfig::default().freeze_transition_secs;
        }
        if !(self.gravity_modes.freeze_settle_speed.is_finite()
            && self.gravity_modes.freeze_settle_speed >= 0.0)
        {
            self.gravity_modes.freeze_settle_speed =
                GravityModesConfig::default().freeze_settle_speed;
        }
        if !self.gravity_modes.weightless_gravity_y.is_finite() {
            self.gravity_modes.weightless_gravity_y = 0.0;
        }
        if !(self.gravity_modes.weightless_linear_damping.is_finite()
            && self.gravity_modes.weightless_linear_damping >= 0.0)
        {
            self.gravity_modes.weightless_linear_damping =
                GravityModesConfig::default().weightless_linear_damping;
        }
        if !(self.materials.steel.thickness.is_finite() && self.materials.steel.thickness > 0.0) {
            self.materials.steel.thickness = SteelMaterialConfig::default().thickness;
        }
        if !(self.materials.glue.thickness.is_finite() && self.materials.glue.thickness > 0.0) {
            self.materials.glue.thickness = GlueMaterialConfig::default().thickness;
        }
        if !(self.materials.trampoline.thickness.is_finite()
            && self.materials.trampoline.thickness > 0.0)
        {
            self.materials.trampoline.thickness = TrampolineMaterialConfig::default().thickness;
        }
        if !(self.materials.rope.thickness.is_finite() && self.materials.rope.thickness > 0.0) {
            self.materials.rope.thickness = RopeMaterialConfig::default().thickness;
        }
        if !(self.materials.rope.segment_length.is_finite()
            && self.materials.rope.segment_length > 1.0)
        {
            self.materials.rope.segment_length = RopeMaterialConfig::default().segment_length;
        }
        if !(self.joints.spring.stiffness.is_finite() && self.joints.spring.stiffness >= 0.0) {
            self.joints.spring.stiffness = SpringJointConfig::default().stiffness;
        }
        if !(self.joints.spring.damping.is_finite() && self.joints.spring.damping >= 0.0) {
            self.joints.spring.damping = SpringJointConfig::default().damping;
        }
        if !(self.soft_body.softness.is_finite()) {
            self.soft_body.softness = SoftBodyConfig::default().softness;
        }
        self.soft_body.softness = self.soft_body.softness.clamp(0.0, 1.0);
        if !(self.soft_body.jelly_softness.is_finite()) {
            self.soft_body.jelly_softness = SoftBodyConfig::default().jelly_softness;
        }
        self.soft_body.jelly_softness = self.soft_body.jelly_softness.clamp(0.0, 1.0);
        if !(self.soft_body.plasticity.is_finite()) {
            self.soft_body.plasticity = SoftBodyConfig::default().plasticity;
        }
        self.soft_body.plasticity = self.soft_body.plasticity.clamp(0.0, 1.0);
        self.soft_body.mesh_resolution = self.soft_body.mesh_resolution.clamp(1, 32);

        self.layout.gaps_in = self.layout.gaps_in.clamp(0, 128);
        self.layout.gaps_out = self.layout.gaps_out.clamp(0, 256);
        if !self.layout.default_split_ratio.is_finite() {
            self.layout.default_split_ratio = 0.5;
        }
        self.layout.default_split_ratio = self.layout.default_split_ratio.clamp(0.1, 0.9);
        self.layout.default_floating_size[0] = self.layout.default_floating_size[0].clamp(64, 8192);
        self.layout.default_floating_size[1] = self.layout.default_floating_size[1].clamp(64, 8192);

        if !(self.rendering.border_width.is_finite() && self.rendering.border_width >= 0.0) {
            self.rendering.border_width = RenderingConfig::default().border_width;
        }

        self.workspaces.count = self.workspaces.count.clamp(1, MAX_WORKSPACES);
        self.input.repeat_delay = self.input.repeat_delay.clamp(0, 5000);
        self.input.repeat_rate = self.input.repeat_rate.clamp(0, 200);
        if !self.input.accel_speed.is_finite() {
            self.input.accel_speed = 0.0;
        }
        self.input.accel_speed = self.input.accel_speed.clamp(-1.0, 1.0);
        if !(self.input.scroll_factor.is_finite() && self.input.scroll_factor > 0.0) {
            self.input.scroll_factor = 1.0;
        }
        self.input.scroll_factor = self.input.scroll_factor.clamp(0.05, 10.0);
        if let Some(size) = &mut self.cursor.size {
            *size = (*size).clamp(8, 256);
        }
        for output in self.outputs.values_mut() {
            if !output.scale.is_finite() {
                output.scale = 1.0;
            }
            output.scale = output.scale.clamp(0.5, 4.0);
            if let Some(position) = &mut output.position {
                for axis in position {
                    *axis = (*axis).clamp(-100_000, 100_000);
                }
            }
        }
    }

    pub fn fingerprint() -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(source) = Self::find_config_source() {
            match source {
                ConfigSource::File(path) => {
                    let mut visited = HashSet::new();
                    hash_file_metadata_recursive(&path, &mut visited, &mut h);
                }
                ConfigSource::LegacyDir(dir) => {
                    dir.hash(&mut h);
                    if let Ok(entries) = std::fs::read_dir(dir) {
                        let mut files: Vec<_> = entries
                            .flatten()
                            .map(|e| e.path())
                            .filter(|p| p.extension().is_some_and(|e| e == "conf"))
                            .collect();
                        files.sort();
                        for path in files {
                            hash_file_metadata(&path, &mut h);
                        }
                    }
                }
            }
        }
        h.finish()
    }

    pub fn find_config_source() -> Option<ConfigSource> {
        if let Some(p) = CONFIG_OVERRIDE.get() {
            return resolve_path_source(p);
        }
        if let Ok(p) = std::env::var("SANDBOXWM_CONFIG")
            && !p.trim().is_empty()
        {
            let pb = PathBuf::from(p);
            if let Some(src) = resolve_path_source(&pb) {
                return Some(src);
            }
        }

        let mut dirs = Vec::new();
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            dirs.push(PathBuf::from(xdg).join("sandboxWM"));
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            dirs.push(PathBuf::from(home).join(".config").join("sandboxWM"));
        }
        dirs.push(PathBuf::from("config"));

        for dir in &dirs {
            if let Some(src) = resolve_dir_source(dir) {
                return Some(src);
            }
        }

        for system_file in [
            "/etc/xdg/sandboxWM/config.toml",
            "/usr/share/sandboxWM/config.toml",
            "/usr/local/share/sandboxWM/config.toml",
        ] {
            let p = PathBuf::from(system_file);
            if p.is_file() {
                return Some(ConfigSource::File(p));
            }
        }
        None
    }

    /// Match unified `[[window_rules]]` plus legacy `floating_apps` and `[window_props.apps.*]`.
    pub fn match_window_rules(
        &self,
        app_id: &str,
        instance: &str,
        title: &str,
        is_xwayland: bool,
    ) -> MatchedWindowRules {
        let mut out = MatchedWindowRules::default();
        if self
            .floating_apps
            .iter()
            .any(|app| !app.is_empty() && app.eq_ignore_ascii_case(app_id))
        {
            out.floating = Some(true);
        }
        let props = self.window_override(app_id);
        out.physics_weight = props.weight;
        out.physics_body = props.body;
        out.physics_weightless = props.floating;

        for rule in &self.window_rules {
            if let Some(xw) = rule.xwayland
                && xw != is_xwayland
            {
                continue;
            }
            if let Some(pat) = &rule.app_id
                && !(rule_matches(pat, app_id)
                    || (!instance.is_empty() && rule_matches(pat, instance)))
            {
                continue;
            }
            if let Some(pat) = &rule.instance
                && !rule_matches(pat, instance)
            {
                continue;
            }
            if let Some(pat) = &rule.title
                && !rule_matches(pat, title)
            {
                continue;
            }
            if let Some(v) = rule.floating {
                out.floating = Some(v);
            }
            if let Some(v) = rule.fullscreen {
                out.fullscreen = Some(v);
            }
            if let Some(v) = rule.workspace {
                out.workspace = Some(v);
            }
            if let Some(v) = rule.size {
                out.size = Some(v);
            }
            if let Some(v) = rule.physics_weight {
                out.physics_weight = Some(v);
            }
            if let Some(v) = rule.physics_body {
                out.physics_body = Some(v);
            }
            if let Some(v) = rule.physics_weightless {
                out.physics_weightless = Some(v);
            }
        }
        out
    }

    /// Legacy helper: default physics props + per-app override.
    pub fn window_override(&self, app_id: &str) -> WindowOverride {
        let props = &self.window_props;
        let mut out = WindowOverride {
            weight: Some(props.default_weight),
            softness: Some(props.default_softness),
            body: None,
            floating: Some(false),
        };
        if props.allow_overrides && !app_id.is_empty() {
            let key = app_id.to_ascii_lowercase();
            if let Some(o) = props
                .apps
                .iter()
                .find(|(k, _)| k.to_ascii_lowercase() == key)
                .map(|(_, v)| v)
            {
                out.weight = o.weight.or(out.weight);
                out.softness = o.softness.or(out.softness);
                out.body = o.body.or(out.body);
                out.floating = o.floating.or(out.floating);
            }
        }
        out
    }

    /// Effective bindings in priority order (user `[[binds]]`, legacy `[controls]`, defaults).
    pub fn effective_binds(&self) -> Vec<CommandBinding> {
        let mut resolved: Vec<CommandBinding> = Vec::new();
        let mut upsert = |binding: CommandBinding| {
            let sig = binding_signature(&binding.key);
            if let Some(sig) = sig
                && let Some(pos) = resolved
                    .iter()
                    .position(|existing| binding_signature(&existing.key).as_ref() == Some(&sig))
            {
                resolved[pos] = binding;
                return;
            }
            resolved.push(binding);
        };

        if self.general.default_binds {
            for b in default_bindings(&self.controls.terminal) {
                upsert(b);
            }
        }
        if self.controls_present {
            for b in bindings_from_controls(&self.controls) {
                upsert(b);
            }
        }
        for b in &self.binds {
            upsert(b.clone());
        }
        resolved
    }

    pub fn workspace_name(&self, idx: usize) -> String {
        self.workspaces
            .names
            .get(idx)
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| format!("{}", idx + 1))
    }
}

fn resolve_path_source(p: &Path) -> Option<ConfigSource> {
    if p.is_file() {
        Some(ConfigSource::File(p.to_path_buf()))
    } else if p.is_dir() {
        resolve_dir_source(p)
    } else {
        None
    }
}

fn resolve_dir_source(dir: &Path) -> Option<ConfigSource> {
    if !dir.is_dir() {
        return None;
    }
    let toml_path = dir.join("config.toml");
    if toml_path.is_file() {
        return Some(ConfigSource::File(toml_path));
    }
    let has_conf = std::fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            p.is_file() && p.extension().is_some_and(|ext| ext == "conf")
        });
    has_conf.then(|| ConfigSource::LegacyDir(dir.to_path_buf()))
}

fn hash_file_metadata<H: std::hash::Hasher>(path: &Path, h: &mut H) {
    use std::hash::Hash;
    path.hash(h);
    if let Ok(meta) = std::fs::metadata(path) {
        meta.len().hash(h);
        if let Ok(mtime) = meta.modified()
            && let Ok(dur) = mtime.duration_since(UNIX_EPOCH)
        {
            dur.as_secs().hash(h);
            dur.subsec_nanos().hash(h);
        }
    }
}

fn hash_file_metadata_recursive<H: std::hash::Hasher>(
    path: &Path,
    visited: &mut HashSet<PathBuf>,
    h: &mut H,
) {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon) {
        return;
    }
    hash_file_metadata(path, h);
    if let Ok(text) = std::fs::read_to_string(path)
        && let Ok(table) = text.parse::<toml::Table>()
        && let Some(toml::Value::Array(includes)) = table.get("include")
    {
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        for inc in includes {
            if let Some(pat) = inc.as_str() {
                for p in expand_include(base, pat) {
                    hash_file_metadata_recursive(&p, visited, h);
                }
            }
        }
    }
}

fn expand_include(base: &Path, pattern: &str) -> Vec<PathBuf> {
    let candidate = if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else {
        base.join(pattern)
    };
    if let Some(file_pat) = candidate.file_name().and_then(|s| s.to_str())
        && (file_pat.contains('*') || file_pat.contains('?'))
    {
        let Some(parent) = candidate.parent() else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(parent) else {
            return Vec::new();
        };
        let mut matched: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| glob_match(file_pat, n))
            })
            .collect();
        matched.sort();
        return matched;
    }
    if candidate.is_file() {
        vec![candidate]
    } else {
        Vec::new()
    }
}

fn load_toml_recursive(
    path: &Path,
    visited: &mut HashSet<PathBuf>,
    merged: &mut toml::Table,
    strict: bool,
    warnings: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let mut table = match text.parse::<toml::Table>() {
        Ok(t) => t,
        Err(e) if strict => return Err(format!("{}: {e}", path.display()).into()),
        Err(e) => {
            warnings.push(format!("syntax error in {}: {e}", path.display()));
            return Ok(());
        }
    };
    let includes = match table.remove("include") {
        Some(toml::Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        Some(_) => {
            warnings.push(format!("{}: 'include' must be an array of paths", path.display()));
            Vec::new()
        }
        None => Vec::new(),
    };
    merge_tables(merged, table);

    let base = path.parent().unwrap_or_else(|| Path::new("."));
    for pat in includes {
        let targets = expand_include(base, &pat);
        if targets.is_empty() {
            warnings.push(format!("{}: include {:?} matched no files", path.display(), pat));
        }
        for target in targets {
            load_toml_recursive(&target, visited, merged, strict, warnings)?;
        }
    }
    Ok(())
}

/// Recursively merges tables and appends arrays (`binds`, `window_rules`, `commands`, `floating_apps`).
fn merge_tables(dst: &mut toml::Table, src: toml::Table) {
    for (key, value) in src {
        match (dst.get_mut(&key), value) {
            (Some(toml::Value::Table(d)), toml::Value::Table(s)) => merge_tables(d, s),
            (Some(toml::Value::Array(d)), toml::Value::Array(s)) => {
                d.extend(s);
            }
            (_, v) => {
                dst.insert(key, v);
            }
        }
    }
}

fn normalize_toml_table(table: &mut toml::Table) {
    // [appearance] -> [rendering]
    if let Some(toml::Value::Table(app)) = table.remove("appearance") {
        match table.get_mut("rendering") {
            Some(toml::Value::Table(ren)) => merge_tables(ren, app),
            _ => {
                table.insert("rendering".into(), toml::Value::Table(app));
            }
        }
    }

    // [physics.{gravity,drawing,materials,joints,soft_body,slicing}] -> top-level equivalents
    if let Some(toml::Value::Table(phys)) = table.get_mut("physics") {
        let sub_mappings = [
            ("gravity", "gravity_modes"),
            ("drawing", "drawing"),
            ("materials", "materials"),
            ("joints", "joints"),
            ("soft_body", "soft_body"),
            ("slicing", "slicing"),
        ];
        let mut extracted = Vec::new();
        for (src_k, dst_k) in sub_mappings {
            if let Some(val) = phys.remove(src_k) {
                extracted.push((dst_k.to_string(), val));
            }
        }
        for (dst_k, val) in extracted {
            if let toml::Value::Table(src_tbl) = val {
                match table.get_mut(&dst_k) {
                    Some(toml::Value::Table(dst_tbl)) => merge_tables(dst_tbl, src_tbl),
                    _ => {
                        table.insert(dst_k, toml::Value::Table(src_tbl));
                    }
                }
            }
        }
    }

    // [input.keyboard] -> flat [input] fields
    if let Some(toml::Value::Table(inp)) = table.get_mut("input")
        && let Some(toml::Value::Table(kbd)) = inp.remove("keyboard")
    {
        for (k, v) in kbd {
            inp.entry(k).or_insert(v);
        }
    }
}

fn collect_unknown_keys(table: &toml::Table, warnings: &mut Vec<String>) {
    const ROOT_KEYS: &[&str] = &[
        "include",
        "general",
        "env",
        "cursor",
        "layout",
        "gpu",
        "physics",
        "controls",
        "gravity_modes",
        "drawing",
        "materials",
        "joints",
        "soft_body",
        "slicing",
        "session",
        "window_props",
        "rendering",
        "appearance",
        "workspaces",
        "input",
        "binds",
        "window_rules",
        "floating_apps",
        "startup",
        "outputs",
    ];
    for (k, v) in table {
        if !ROOT_KEYS.contains(&k.as_str()) {
            warnings.push(format!("unknown top-level key '{k}'"));
            continue;
        }
        if let toml::Value::Table(sub) = v {
            let allowed: Option<&[&str]> = match k.as_str() {
                "general" => Some(&[
                    "gpu",
                    "default_mode",
                    "focus_follows_mouse",
                    "cursor_warp",
                    "default_binds",
                ]),
                "cursor" => Some(&["theme", "size"]),
                "layout" => Some(&[
                    "gaps_in",
                    "gaps_out",
                    "default_split_ratio",
                    "smart_gaps",
                    "default_floating_size",
                ]),
                "rendering" | "appearance" => Some(&[
                    "background",
                    "border_width",
                    "border_color",
                    "border_active_color",
                    "border_floating_color",
                ]),
                "workspaces" => Some(&["count", "names"]),
                "startup" => Some(&["commands"]),
                "slicing" => Some(&["min_piece_size", "cut_gap"]),
                "gravity_modes" => Some(&[
                    "freeze_transition_secs",
                    "freeze_settle_speed",
                    "weightless_gravity_y",
                    "weightless_linear_damping",
                ]),
                "drawing" => Some(&[
                    "min_point_spacing",
                    "default_thickness",
                    "max_points",
                    "preview_color",
                    "default_material",
                ]),
                "soft_body" => Some(&[
                    "softness",
                    "impact_squash",
                    "plasticity",
                    "jelly_softness",
                    "jelly_impact_squash",
                    "mesh_resolution",
                    "text_reprojection",
                ]),
                "session" => Some(&[
                    "enabled",
                    "autosave",
                    "autosave_interval_secs",
                    "save_path",
                    "format",
                    "restore_apps",
                    "restore_timeout_secs",
                ]),
                "physics" => Some(&[
                    "physics_dt",
                    "gravity_y",
                    "floor_y",
                    "floor_half_w",
                    "floor_half_h",
                    "floor_visible",
                    "floor_color",
                    "floor_dots",
                    "density",
                    "linear_damping",
                    "angular_damping",
                    "friction",
                    "restitution",
                    "max_drag_speed",
                    "spin_rate",
                    "camera_step",
                    "camera_lerp",
                    "zoom_min",
                    "zoom_max",
                    "gravity",
                    "drawing",
                    "materials",
                    "joints",
                    "soft_body",
                    "slicing",
                ]),
                "input" => Some(&[
                    "layout",
                    "variant",
                    "options",
                    "model",
                    "rules",
                    "repeat_delay",
                    "repeat_rate",
                    "tap_to_click",
                    "natural_scroll",
                    "left_handed",
                    "disable_while_typing",
                    "accel_speed",
                    "accel_profile",
                    "pointer_lock",
                    "xwayland_pointer_lock",
                    "tap_drag",
                    "tap_button_map",
                    "scroll_method",
                    "click_method",
                    "middle_emulation",
                    "scroll_factor",
                    "keyboard",
                    "pointer",
                    "touchpad",
                    "devices",
                ]),
                _ => None,
            };
            if let Some(keys) = allowed {
                for sk in sub.keys() {
                    if !keys.contains(&sk.as_str()) {
                        warnings.push(format!("unknown key '{k}.{sk}'"));
                    }
                }
            }
        }
    }
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi = None;
    let mut star_ti = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn rule_matches(pattern: &str, value: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    if pattern.contains('*') || pattern.contains('?') {
        glob_match(pattern, value)
    } else {
        pattern.eq_ignore_ascii_case(value)
    }
}

pub fn is_valid_color(s: &str) -> bool {
    let hex = s.trim().trim_start_matches('#');
    matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_mode_str(s: &str) -> bool {
    let (size, refresh) = s.split_once('@').map_or((s, None), |(a, b)| (a, Some(b)));
    let Some((w, h)) = size.split_once('x') else {
        return false;
    };
    w.parse::<u16>().is_ok()
        && h.parse::<u16>().is_ok()
        && refresh.is_none_or(|r| r.parse::<f64>().is_ok_and(|v| v > 0.0))
}

pub fn parse_transform(s: &str) -> Option<smithay::utils::Transform> {
    use smithay::utils::Transform;
    match s.trim().to_ascii_lowercase().as_str() {
        "" | "normal" => Some(Transform::Normal),
        "90" => Some(Transform::_90),
        "180" => Some(Transform::_180),
        "270" => Some(Transform::_270),
        "flipped" => Some(Transform::Flipped),
        "flipped-90" | "flipped_90" => Some(Transform::Flipped90),
        "flipped-180" | "flipped_180" => Some(Transform::Flipped180),
        "flipped-270" | "flipped_270" => Some(Transform::Flipped270),
        _ => None,
    }
}

/// `#rrggbb` / `#rrggbbaa` → linear RGBA 0..1. Invalid string → white.
pub fn parse_color(s: &str) -> [f32; 4] {
    let hex = s.trim().trim_start_matches('#');
    let byte = |i: usize| {
        hex.get(i..i + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .map(|b| b as f32 / 255.0)
    };
    match hex.len() {
        6 | 8 => {
            let a = if hex.len() == 8 { byte(6) } else { Some(1.0) };
            match (byte(0), byte(2), byte(4), a) {
                (Some(r), Some(g), Some(b), Some(a)) => [r, g, b, a],
                _ => [1.0; 4],
            }
        }
        _ => [1.0; 4],
    }
}

// ── General, Cursor & Layout ───────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub gpu: Option<PathBuf>,
    pub default_mode: String,
    pub focus_follows_mouse: bool,
    pub cursor_warp: bool,
    pub default_binds: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            gpu: None,
            default_mode: "tiling".into(),
            focus_follows_mouse: false,
            cursor_warp: false,
            default_binds: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorConfig {
    pub theme: Option<String>,
    pub size: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutConfig {
    pub gaps_in: i32,
    pub gaps_out: i32,
    pub default_split_ratio: f64,
    pub smart_gaps: bool,
    pub default_floating_size: [i32; 2],
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            gaps_in: 4,
            gaps_out: 8,
            default_split_ratio: 0.5,
            smart_gaps: false,
            default_floating_size: [800, 600],
        }
    }
}

// ── Physics ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PhysicsConfig {
    pub physics_dt: f32,
    pub gravity_y: f32,
    pub floor_y: Option<f32>,
    pub floor_half_w: f32,
    pub floor_half_h: f32,
    pub floor_visible: bool,
    pub floor_color: String,
    pub floor_dots: bool,
    pub density: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub friction: f32,
    pub restitution: f32,
    pub max_drag_speed: f32,
    pub spin_rate: f32,
    pub camera_step: f64,
    pub camera_lerp: f64,
    pub zoom_min: f64,
    pub zoom_max: f64,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self {
            physics_dt: 1.0 / 60.0,
            gravity_y: 1500.0,
            floor_y: None,
            floor_half_w: 50_000.0,
            floor_half_h: 100.0,
            floor_visible: true,
            floor_color: "#cccccc".into(),
            floor_dots: true,
            density: 0.002,
            linear_damping: 1.5,
            angular_damping: 3.5,
            friction: 0.85,
            restitution: 0.2,
            max_drag_speed: 12000.0,
            spin_rate: 2.0,
            camera_step: 120.0,
            camera_lerp: 0.15,
            zoom_min: 0.1,
            zoom_max: 3.0,
        }
    }
}

// ── Keybindings & Legacy Controls ──────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindAction {
    Close,
    Quit,
    Reload,
    Fullscreen,
    ToggleFloating,
    TogglePhysics,
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    FocusNext,
    FocusPrev,
    MoveLeft,
    MoveRight,
    MoveUp,
    MoveDown,
    ResizeLeft,
    ResizeRight,
    ResizeUp,
    ResizeDown,
    ToggleSplit,
    Equalize,
    Workspace(usize),
    WorkspaceNext,
    WorkspacePrev,
    MoveToWorkspace(usize),
    MoveToWorkspaceAndFollow(usize),
    FocusOutputNext,
    MoveToOutputNext,
    GravityNormal,
    GravityTiling,
    GravityZero,
    FloatWindow,
    DrawTool,
    KnifeTool,
    WeldWindows,
    SpringWindows,
    RopeWindows,
    UnlinkWindow,
    ToggleSoft,
    RestoreWindow,
    GatherWindows,
    SaveSession,
    CameraLeft,
    CameraRight,
    CameraUp,
    CameraDown,
    CameraZoomIn,
    CameraZoomOut,
    CameraReset,
    SpinLeft,
    SpinRight,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandBinding {
    pub key: String,
    #[serde(alias = "command")]
    pub exec: Option<String>,
    pub action: Option<BindAction>,
}

pub fn split_binding(binding: &str) -> Option<(Vec<&str>, &str)> {
    let trimmed = binding.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(prefix) = trimmed.strip_suffix("++") {
        let mods: Vec<&str> = prefix
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        return Some((mods, "+"));
    }
    if trimmed == "+" {
        return Some((Vec::new(), "+"));
    }
    let parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last()?;
    if key.is_empty() {
        return None;
    }
    Some((mods.to_vec(), *key))
}

fn binding_signature(binding: &str) -> Option<(bool, bool, bool, bool, String)> {
    let (mods, key) = split_binding(binding)?;
    let (mut logo, mut ctrl, mut alt, mut shift) = (false, false, false, false);
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "super" | "logo" | "mod4" => logo = true,
            "ctrl" | "control" => ctrl = true,
            "alt" | "mod1" => alt = true,
            "shift" => shift = true,
            _ => return None,
        }
    }
    let sym = parse_keysym_name(key);
    let norm_key = if sym != 0 {
        format!("sym:{sym}")
    } else {
        key.to_ascii_lowercase()
    };
    Some((logo, ctrl, alt, shift, norm_key))
}

pub fn parse_keysym_name(key: &str) -> u32 {
    use smithay::input::keyboard::xkb;
    let key = match key {
        "+" => "plus",
        "-" => "minus",
        "=" => "equal",
        _ => key,
    };
    let sym = u32::from(xkb::keysym_from_name(key, xkb::KEYSYM_NO_FLAGS));
    if sym != 0 {
        return sym;
    }
    u32::from(xkb::keysym_from_name(key, xkb::KEYSYM_CASE_INSENSITIVE))
}

pub fn is_valid_binding_syntax(binding: &str) -> bool {
    let Some((mods, key)) = split_binding(binding) else {
        return false;
    };
    for m in mods {
        if !matches!(
            m.to_ascii_lowercase().as_str(),
            "super" | "logo" | "mod4" | "ctrl" | "control" | "alt" | "mod1" | "shift"
        ) {
            return false;
        }
    }
    parse_keysym_name(key) != 0
}

fn default_bindings(terminal: &str) -> Vec<CommandBinding> {
    let mut out = vec![
        CommandBinding {
            key: "Super+Return".into(),
            exec: Some(terminal.to_string()),
            action: None,
        },
        CommandBinding {
            key: "Super+w".into(),
            exec: None,
            action: Some(BindAction::Close),
        },
        CommandBinding {
            key: "Super+q".into(),
            exec: None,
            action: Some(BindAction::Quit),
        },
        CommandBinding {
            key: "Super+Escape".into(),
            exec: None,
            action: Some(BindAction::Quit),
        },
        CommandBinding {
            key: "Super+f".into(),
            exec: None,
            action: Some(BindAction::Fullscreen),
        },
        CommandBinding {
            key: "Super+v".into(),
            exec: None,
            action: Some(BindAction::ToggleFloating),
        },
        CommandBinding {
            key: "Super+g".into(),
            exec: None,
            action: Some(BindAction::TogglePhysics),
        },
        CommandBinding {
            key: "Super+F6".into(),
            exec: None,
            action: Some(BindAction::Reload),
        },
        CommandBinding {
            key: "Super+Left".into(),
            exec: None,
            action: Some(BindAction::FocusLeft),
        },
        CommandBinding {
            key: "Super+Right".into(),
            exec: None,
            action: Some(BindAction::FocusRight),
        },
        CommandBinding {
            key: "Super+Up".into(),
            exec: None,
            action: Some(BindAction::FocusUp),
        },
        CommandBinding {
            key: "Super+Down".into(),
            exec: None,
            action: Some(BindAction::FocusDown),
        },
        CommandBinding {
            key: "Super+Tab".into(),
            exec: None,
            action: Some(BindAction::FocusNext),
        },
        CommandBinding {
            key: "Super+Shift+Tab".into(),
            exec: None,
            action: Some(BindAction::FocusPrev),
        },
        CommandBinding {
            key: "Super+Shift+Left".into(),
            exec: None,
            action: Some(BindAction::MoveLeft),
        },
        CommandBinding {
            key: "Super+Shift+Right".into(),
            exec: None,
            action: Some(BindAction::MoveRight),
        },
        CommandBinding {
            key: "Super+Shift+Up".into(),
            exec: None,
            action: Some(BindAction::MoveUp),
        },
        CommandBinding {
            key: "Super+Shift+Down".into(),
            exec: None,
            action: Some(BindAction::MoveDown),
        },
        CommandBinding {
            key: "Super+Ctrl+Left".into(),
            exec: None,
            action: Some(BindAction::ResizeLeft),
        },
        CommandBinding {
            key: "Super+Ctrl+Right".into(),
            exec: None,
            action: Some(BindAction::ResizeRight),
        },
        CommandBinding {
            key: "Super+Ctrl+Up".into(),
            exec: None,
            action: Some(BindAction::ResizeUp),
        },
        CommandBinding {
            key: "Super+Ctrl+Down".into(),
            exec: None,
            action: Some(BindAction::ResizeDown),
        },
        CommandBinding {
            key: "Super+t".into(),
            exec: None,
            action: Some(BindAction::ToggleSplit),
        },
        CommandBinding {
            key: "Super+F1".into(),
            exec: None,
            action: Some(BindAction::GravityNormal),
        },
        CommandBinding {
            key: "Super+F2".into(),
            exec: None,
            action: Some(BindAction::GravityTiling),
        },
        CommandBinding {
            key: "Super+F3".into(),
            exec: None,
            action: Some(BindAction::FloatWindow),
        },
        CommandBinding {
            key: "Super+F4".into(),
            exec: None,
            action: Some(BindAction::GravityZero),
        },
        CommandBinding {
            key: "Super+F5".into(),
            exec: None,
            action: Some(BindAction::SaveSession),
        },
        CommandBinding {
            key: "Super+p".into(),
            exec: None,
            action: Some(BindAction::DrawTool),
        },
        CommandBinding {
            key: "Super+x".into(),
            exec: None,
            action: Some(BindAction::KnifeTool),
        },
        CommandBinding {
            key: "Super+e".into(),
            exec: None,
            action: Some(BindAction::WeldWindows),
        },
        CommandBinding {
            key: "Super+s".into(),
            exec: None,
            action: Some(BindAction::SpringWindows),
        },
        CommandBinding {
            key: "Super+r".into(),
            exec: None,
            action: Some(BindAction::RopeWindows),
        },
        CommandBinding {
            key: "Super+u".into(),
            exec: None,
            action: Some(BindAction::UnlinkWindow),
        },
        CommandBinding {
            key: "Super+j".into(),
            exec: None,
            action: Some(BindAction::ToggleSoft),
        },
        CommandBinding {
            key: "Super+z".into(),
            exec: None,
            action: Some(BindAction::RestoreWindow),
        },
        CommandBinding {
            key: "Super+c".into(),
            exec: None,
            action: Some(BindAction::GatherWindows),
        },
        CommandBinding {
            key: "Super+a".into(),
            exec: None,
            action: Some(BindAction::SpinLeft),
        },
        CommandBinding {
            key: "Super+d".into(),
            exec: None,
            action: Some(BindAction::SpinRight),
        },
        CommandBinding {
            key: "Super+minus".into(),
            exec: None,
            action: Some(BindAction::CameraZoomOut),
        },
        CommandBinding {
            key: "Super+equal".into(),
            exec: None,
            action: Some(BindAction::CameraZoomIn),
        },
        CommandBinding {
            key: "Super+BackSpace".into(),
            exec: None,
            action: Some(BindAction::CameraReset),
        },
    ];
    for (idx, digit) in ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"]
        .into_iter()
        .enumerate()
    {
        out.push(CommandBinding {
            key: format!("Super+{digit}"),
            exec: None,
            action: Some(BindAction::Workspace(idx + 1)),
        });
        out.push(CommandBinding {
            key: format!("Super+Shift+{digit}"),
            exec: None,
            action: Some(BindAction::MoveToWorkspace(idx + 1)),
        });
    }
    out
}

fn bindings_from_controls(c: &ControlsConfig) -> Vec<CommandBinding> {
    let mut out = Vec::new();
    if !c.spawn_terminal.trim().is_empty() {
        out.push(CommandBinding {
            key: format!("Super+{}", c.spawn_terminal.trim()),
            exec: Some(c.terminal.clone()),
            action: None,
        });
    }
    let mut add_action = |key: &str, action: BindAction| {
        if !key.trim().is_empty() {
            out.push(CommandBinding {
                key: format!("Super+{}", key.trim()),
                exec: None,
                action: Some(action),
            });
        }
    };
    for q in &c.quit {
        add_action(q, BindAction::Quit);
    }
    add_action(&c.close_window, BindAction::Close);
    add_action(&c.toggle_physics, BindAction::TogglePhysics);
    add_action(&c.spin_left, BindAction::SpinLeft);
    add_action(&c.spin_right, BindAction::SpinRight);
    add_action(&c.camera_left, BindAction::FocusLeft);
    add_action(&c.camera_right, BindAction::FocusRight);
    add_action(&c.camera_up, BindAction::FocusUp);
    add_action(&c.camera_down, BindAction::FocusDown);
    add_action(&c.fullscreen, BindAction::Fullscreen);
    add_action(&c.gravity_normal, BindAction::GravityNormal);
    add_action(&c.gravity_tiling, BindAction::GravityTiling);
    add_action(&c.float_window, BindAction::FloatWindow);
    add_action(&c.gravity_zero, BindAction::GravityZero);
    add_action(&c.draw_tool, BindAction::DrawTool);
    add_action(&c.knife_tool, BindAction::KnifeTool);
    add_action(&c.weld_windows, BindAction::WeldWindows);
    add_action(&c.spring_windows, BindAction::SpringWindows);
    add_action(&c.rope_windows, BindAction::RopeWindows);
    add_action(&c.unlink_window, BindAction::UnlinkWindow);
    add_action(&c.toggle_soft, BindAction::ToggleSoft);
    add_action(&c.restore_window, BindAction::RestoreWindow);
    add_action(&c.gather_windows, BindAction::GatherWindows);
    add_action(&c.save_session, BindAction::SaveSession);
    add_action(&c.reload, BindAction::Reload);
    add_action(&c.toggle_floating, BindAction::ToggleFloating);
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlsConfig {
    pub terminal: String,
    pub spawn_terminal: String,
    pub quit: Vec<String>,
    pub close_window: String,
    pub toggle_physics: String,
    pub spin_left: String,
    pub spin_right: String,
    pub camera_left: String,
    pub camera_right: String,
    pub camera_up: String,
    pub camera_down: String,
    pub fullscreen: String,
    pub gravity_normal: String,
    pub gravity_tiling: String,
    pub float_window: String,
    pub gravity_zero: String,
    pub draw_tool: String,
    pub knife_tool: String,
    pub weld_windows: String,
    pub spring_windows: String,
    pub rope_windows: String,
    pub unlink_window: String,
    pub toggle_soft: String,
    pub restore_window: String,
    pub gather_windows: String,
    pub save_session: String,
    pub reload: String,
    pub toggle_floating: String,
}

impl Default for ControlsConfig {
    fn default() -> Self {
        Self {
            terminal: "kitty".into(),
            spawn_terminal: "Return".into(),
            quit: vec!["q".into(), "Escape".into()],
            close_window: "w".into(),
            toggle_physics: "g".into(),
            spin_left: "a".into(),
            spin_right: "d".into(),
            camera_left: "Left".into(),
            camera_right: "Right".into(),
            camera_up: "Up".into(),
            camera_down: "Down".into(),
            fullscreen: "f".into(),
            gravity_normal: "F1".into(),
            gravity_tiling: "F2".into(),
            float_window: "F3".into(),
            gravity_zero: "F4".into(),
            draw_tool: "p".into(),
            knife_tool: "x".into(),
            weld_windows: "e".into(),
            spring_windows: "s".into(),
            rope_windows: "r".into(),
            unlink_window: "u".into(),
            toggle_soft: "j".into(),
            restore_window: "z".into(),
            gather_windows: "c".into(),
            save_session: "F5".into(),
            reload: "F6".into(),
            toggle_floating: "v".into(),
        }
    }
}

impl ControlsConfig {
    pub fn matches_key(name: &str, keysym: u32) -> bool {
        keysym_name(keysym)
            .map(|n| n.eq_ignore_ascii_case(name.trim()))
            .unwrap_or(false)
    }

    pub fn matches_digit_key(name: &str, evdev: u32) -> bool {
        let digit = match evdev {
            2..=10 => (b'1' + (evdev - 2) as u8) as char,
            11 => '0',
            _ => return false,
        };
        let name = name.trim();
        name.len() == 1 && name.starts_with(digit)
    }

    pub fn is_quit(&self, keysym: u32) -> bool {
        self.quit.iter().any(|k| Self::matches_key(k, keysym))
    }
}

fn keysym_name(keysym: u32) -> Option<&'static str> {
    use smithay::input::keyboard::keysyms as xkb;
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    if (xkb::KEY_a..=xkb::KEY_z).contains(&keysym) {
        return Some(LETTERS[(keysym - xkb::KEY_a) as usize]);
    }
    if (xkb::KEY_A..=xkb::KEY_Z).contains(&keysym) {
        return Some(LETTERS[(keysym - xkb::KEY_A) as usize]);
    }
    Some(match keysym {
        xkb::KEY_Return => "Return",
        xkb::KEY_Escape => "Escape",
        xkb::KEY_space => "space",
        xkb::KEY_Tab => "Tab",
        xkb::KEY_BackSpace => "BackSpace",
        xkb::KEY_Delete => "Delete",
        xkb::KEY_Left => "Left",
        xkb::KEY_Right => "Right",
        xkb::KEY_Up => "Up",
        xkb::KEY_Down => "Down",
        xkb::KEY_minus => "minus",
        xkb::KEY_equal => "equal",
        xkb::KEY_F1 => "F1",
        xkb::KEY_F2 => "F2",
        xkb::KEY_F3 => "F3",
        xkb::KEY_F4 => "F4",
        xkb::KEY_F5 => "F5",
        xkb::KEY_F6 => "F6",
        xkb::KEY_F7 => "F7",
        xkb::KEY_F8 => "F8",
        xkb::KEY_F9 => "F9",
        xkb::KEY_F10 => "F10",
        xkb::KEY_F11 => "F11",
        xkb::KEY_F12 => "F12",
        xkb::KEY_0 => "0",
        xkb::KEY_1 => "1",
        xkb::KEY_2 => "2",
        xkb::KEY_3 => "3",
        xkb::KEY_4 => "4",
        xkb::KEY_5 => "5",
        xkb::KEY_6 => "6",
        xkb::KEY_7 => "7",
        xkb::KEY_8 => "8",
        xkb::KEY_9 => "9",
        _ => return None,
    })
}

// ── Workspaces ─────────────────────────────────────────────────────

pub const MAX_WORKSPACES: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspacesConfig {
    pub count: usize,
    pub names: Vec<String>,
}

impl Default for WorkspacesConfig {
    fn default() -> Self {
        Self {
            count: 5,
            names: Vec::new(),
        }
    }
}

// ── Input & Devices ────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceInputOverrides {
    pub tap_to_click: Option<bool>,
    pub tap_drag: Option<bool>,
    pub tap_button_map: Option<String>,
    pub natural_scroll: Option<bool>,
    pub left_handed: Option<bool>,
    pub disable_while_typing: Option<bool>,
    pub accel_speed: Option<f64>,
    pub accel_profile: Option<String>,
    pub scroll_method: Option<String>,
    pub click_method: Option<String>,
    pub middle_emulation: Option<bool>,
    pub scroll_factor: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct ResolvedDeviceInput {
    pub tap_to_click: bool,
    pub tap_drag: bool,
    pub tap_button_map: Option<String>,
    pub natural_scroll: bool,
    pub left_handed: bool,
    pub disable_while_typing: bool,
    pub accel_speed: f64,
    pub accel_profile: Option<String>,
    pub scroll_method: Option<String>,
    pub click_method: Option<String>,
    pub middle_emulation: bool,
    pub scroll_factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InputConfig {
    pub layout: String,
    pub variant: String,
    pub options: Option<String>,
    pub model: String,
    pub rules: String,
    pub repeat_delay: i32,
    pub repeat_rate: i32,
    pub tap_to_click: bool,
    pub tap_drag: bool,
    pub tap_button_map: Option<String>,
    pub natural_scroll: bool,
    pub left_handed: bool,
    pub disable_while_typing: bool,
    pub accel_speed: f64,
    pub accel_profile: Option<String>,
    pub scroll_method: Option<String>,
    pub click_method: Option<String>,
    pub middle_emulation: bool,
    pub scroll_factor: f64,
    pub pointer_lock: bool,
    pub xwayland_pointer_lock: bool,
    pub pointer: DeviceInputOverrides,
    pub touchpad: DeviceInputOverrides,
    pub devices: HashMap<String, DeviceInputOverrides>,
}

impl InputConfig {
    pub fn xkb_config(&self) -> smithay::input::keyboard::XkbConfig<'_> {
        smithay::input::keyboard::XkbConfig {
            layout: &self.layout,
            variant: &self.variant,
            options: self.options.clone(),
            model: &self.model,
            rules: &self.rules,
        }
    }

    pub fn resolve_for_device(&self, name: &str, is_touchpad: bool) -> ResolvedDeviceInput {
        let mut r = ResolvedDeviceInput {
            tap_to_click: self.tap_to_click,
            tap_drag: self.tap_drag,
            tap_button_map: self.tap_button_map.clone(),
            natural_scroll: self.natural_scroll,
            left_handed: self.left_handed,
            disable_while_typing: self.disable_while_typing,
            accel_speed: self.accel_speed,
            accel_profile: self.accel_profile.clone(),
            scroll_method: self.scroll_method.clone(),
            click_method: self.click_method.clone(),
            middle_emulation: self.middle_emulation,
            scroll_factor: self.scroll_factor,
        };
        let apply = |dst: &mut ResolvedDeviceInput, o: &DeviceInputOverrides| {
            if let Some(v) = o.tap_to_click {
                dst.tap_to_click = v;
            }
            if let Some(v) = o.tap_drag {
                dst.tap_drag = v;
            }
            if let Some(v) = &o.tap_button_map {
                dst.tap_button_map = Some(v.clone());
            }
            if let Some(v) = o.natural_scroll {
                dst.natural_scroll = v;
            }
            if let Some(v) = o.left_handed {
                dst.left_handed = v;
            }
            if let Some(v) = o.disable_while_typing {
                dst.disable_while_typing = v;
            }
            if let Some(v) = o.accel_speed
                && v.is_finite()
            {
                dst.accel_speed = v.clamp(-1.0, 1.0);
            }
            if let Some(v) = &o.accel_profile {
                dst.accel_profile = Some(v.clone());
            }
            if let Some(v) = &o.scroll_method {
                dst.scroll_method = Some(v.clone());
            }
            if let Some(v) = &o.click_method {
                dst.click_method = Some(v.clone());
            }
            if let Some(v) = o.middle_emulation {
                dst.middle_emulation = v;
            }
            if let Some(v) = o.scroll_factor
                && v.is_finite()
                && v > 0.0
            {
                dst.scroll_factor = v.clamp(0.05, 10.0);
            }
        };
        apply(&mut r, if is_touchpad { &self.touchpad } else { &self.pointer });
        if let Some(dev_override) = self
            .devices
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
        {
            apply(&mut r, dev_override);
        }
        r
    }
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            layout: String::new(),
            variant: String::new(),
            options: None,
            model: String::new(),
            rules: String::new(),
            repeat_delay: 200,
            repeat_rate: 25,
            tap_to_click: true,
            tap_drag: true,
            tap_button_map: None,
            natural_scroll: false,
            left_handed: false,
            disable_while_typing: true,
            accel_speed: 0.0,
            accel_profile: None,
            scroll_method: None,
            click_method: None,
            middle_emulation: false,
            scroll_factor: 1.0,
            pointer_lock: true,
            xwayland_pointer_lock: true,
            pointer: DeviceInputOverrides::default(),
            touchpad: DeviceInputOverrides::default(),
            devices: HashMap::new(),
        }
    }
}

// ── Window Rules, Startup & Outputs ────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowRule {
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub instance: Option<String>,
    pub xwayland: Option<bool>,
    pub floating: Option<bool>,
    pub fullscreen: Option<bool>,
    pub workspace: Option<usize>,
    pub size: Option<[i32; 2]>,
    pub physics_weight: Option<f32>,
    pub physics_body: Option<BodyKind>,
    pub physics_weightless: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct MatchedWindowRules {
    pub floating: Option<bool>,
    pub fullscreen: Option<bool>,
    pub workspace: Option<usize>,
    pub size: Option<[i32; 2]>,
    pub physics_weight: Option<f32>,
    pub physics_body: Option<BodyKind>,
    pub physics_weightless: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupConfig {
    pub commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputConfig {
    pub mode: String,
    pub scale: f64,
    pub position: Option<[i32; 2]>,
    pub transform: String,
    pub vrr: bool,
    pub disabled: bool,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            mode: "preferred".into(),
            scale: 1.0,
            position: None,
            transform: "normal".into(),
            vrr: false,
            disabled: false,
        }
    }
}

impl OutputConfig {
    pub fn wl_transform(&self) -> smithay::utils::Transform {
        parse_transform(&self.transform).unwrap_or(smithay::utils::Transform::Normal)
    }
}

// ── Gravity Modes, Drawing, Materials, Joints, SoftBody, Slicing ───

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GravityModesConfig {
    pub freeze_transition_secs: f32,
    pub freeze_settle_speed: f32,
    pub weightless_gravity_y: f32,
    pub weightless_linear_damping: f32,
}

impl Default for GravityModesConfig {
    fn default() -> Self {
        Self {
            freeze_transition_secs: 0.35,
            freeze_settle_speed: 5.0,
            weightless_gravity_y: 0.0,
            weightless_linear_damping: 0.3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DrawingConfig {
    pub min_point_spacing: f32,
    pub default_thickness: f32,
    pub max_points: u32,
    pub preview_color: String,
    pub default_material: String,
}

impl Default for DrawingConfig {
    fn default() -> Self {
        Self {
            min_point_spacing: 8.0,
            default_thickness: 12.0,
            max_points: 512,
            preview_color: "#ffffff".into(),
            default_material: "steel".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MaterialsConfig {
    pub steel: SteelMaterialConfig,
    pub glue: GlueMaterialConfig,
    pub trampoline: TrampolineMaterialConfig,
    pub rope: RopeMaterialConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SteelMaterialConfig {
    pub friction: f32,
    pub restitution: f32,
    pub thickness: f32,
    pub color: String,
}

impl Default for SteelMaterialConfig {
    fn default() -> Self {
        Self {
            friction: 0.8,
            restitution: 0.05,
            thickness: 12.0,
            color: "#8a8f98".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GlueMaterialConfig {
    pub friction: f32,
    pub restitution: f32,
    pub thickness: f32,
    pub color: String,
    pub detach_force: f32,
}

impl Default for GlueMaterialConfig {
    fn default() -> Self {
        Self {
            friction: 5.0,
            restitution: 0.0,
            thickness: 10.0,
            color: "#c9a227".into(),
            detach_force: 2000.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TrampolineMaterialConfig {
    pub friction: f32,
    pub restitution: f32,
    pub thickness: f32,
    pub color: String,
}

impl Default for TrampolineMaterialConfig {
    fn default() -> Self {
        Self {
            friction: 0.3,
            restitution: 1.4,
            thickness: 10.0,
            color: "#3aa1ff".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RopeMaterialConfig {
    pub segment_length: f32,
    pub segment_count: u32,
    pub thickness: f32,
    pub color: String,
    pub joint_stiffness: f32,
    pub pin: String,
    pub hook_windows: bool,
}

impl Default for RopeMaterialConfig {
    fn default() -> Self {
        Self {
            segment_length: 20.0,
            segment_count: 64,
            thickness: 6.0,
            color: "#b07a48".into(),
            joint_stiffness: 1.0,
            pin: "start".into(),
            hook_windows: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JointsConfig {
    pub weld: WeldJointConfig,
    pub spring: SpringJointConfig,
    pub rope: RopeJointConfig,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WeldJointConfig {
    pub break_force: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SpringJointConfig {
    pub stiffness: f32,
    pub damping: f32,
    pub rest_length: f32,
    pub color: String,
}

impl Default for SpringJointConfig {
    fn default() -> Self {
        Self {
            stiffness: 200.0,
            damping: 10.0,
            rest_length: 0.0,
            color: "#7fd18b".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RopeJointConfig {
    pub segment_length: f32,
    pub max_length: f32,
    pub collides_with_linked_windows: bool,
}

impl Default for RopeJointConfig {
    fn default() -> Self {
        Self {
            segment_length: 20.0,
            max_length: 600.0,
            collides_with_linked_windows: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SoftBodyConfig {
    pub softness: f32,
    pub impact_squash: f32,
    pub plasticity: f32,
    pub jelly_softness: f32,
    pub jelly_impact_squash: f32,
    pub mesh_resolution: u32,
    pub text_reprojection: bool,
}

impl Default for SoftBodyConfig {
    fn default() -> Self {
        Self {
            softness: 0.5,
            impact_squash: 0.5,
            plasticity: 0.7,
            jelly_softness: 0.9,
            jelly_impact_squash: 0.9,
            mesh_resolution: 10,
            text_reprojection: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SlicingConfig {
    pub min_piece_size: f32,
    pub cut_gap: f32,
}

impl Default for SlicingConfig {
    fn default() -> Self {
        Self {
            min_piece_size: 0.0,
            cut_gap: 4.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionConfig {
    pub enabled: bool,
    pub autosave: bool,
    pub autosave_interval_secs: u32,
    pub save_path: String,
    pub format: String,
    pub restore_apps: bool,
    pub restore_timeout_secs: u32,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            autosave: true,
            autosave_interval_secs: 60,
            save_path: String::new(),
            format: "toml".into(),
            restore_apps: true,
            restore_timeout_secs: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowPropsConfig {
    pub default_weight: f32,
    pub default_softness: f32,
    pub allow_overrides: bool,
    pub apps: HashMap<String, WindowOverride>,
}

impl Default for WindowPropsConfig {
    fn default() -> Self {
        Self {
            default_weight: 1.0,
            default_softness: 0.0,
            allow_overrides: true,
            apps: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKind {
    #[default]
    Rigid,
    Soft,
    Jelly,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowOverride {
    pub weight: Option<f32>,
    pub softness: Option<f32>,
    pub body: Option<BodyKind>,
    pub floating: Option<bool>,
}

impl WindowOverride {
    pub fn body_kind(&self) -> BodyKind {
        self.body.unwrap_or(if self.softness.unwrap_or(0.0) > 0.0 {
            BodyKind::Soft
        } else {
            BodyKind::Rigid
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderingConfig {
    pub background: String,
    pub border_width: f32,
    pub border_color: String,
    pub border_active_color: String,
    pub border_floating_color: String,
}

impl Default for RenderingConfig {
    fn default() -> Self {
        Self {
            background: "#14141f".into(),
            border_width: 2.0,
            border_color: "#4a4e5e".into(),
            border_active_color: "#7aa2f7".into(),
            border_floating_color: "#bb9af7".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_sections_across_files_merge() {
        let dir = std::env::temp_dir().join(format!("sandboxwm-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.conf"),
            "[physics]\ngravity_y = 10.0\n[gravity_modes]\nweightless_gravity_y = 1.0\n[[binds]]\nkey = \"Super+a\"\ncommand = \"a\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("b.conf"),
            "[gravity_modes]\nfreeze_transition_secs = 2.0\n[controls]\nterminal = \"foot\"\n[[binds]]\nkey = \"Super+b\"\ncommand = \"b\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("c.conf"), "this is not toml [[[").unwrap();
        let cfg = Config::load_from_dir(&dir).unwrap();
        assert_eq!(cfg.physics.gravity_y, 10.0);
        assert_eq!(cfg.gravity_modes.weightless_gravity_y, 1.0);
        assert_eq!(cfg.gravity_modes.freeze_transition_secs, 2.0);
        assert_eq!(cfg.controls.terminal, "foot");
        assert_eq!(cfg.binds.len(), 2, "arrays must append across files");
        assert!(
            Config::read_dir(&dir, true).is_err(),
            "a live reload must reject the entire invalid edit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_toml_with_includes_and_nested_sections() {
        let dir = std::env::temp_dir().join(format!("sandboxwm-toml-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("conf.d")).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            r##"
include = ["conf.d/*.toml"]
[general]
focus_follows_mouse = true
[appearance]
background = "#11111b"
border_floating_color = "#cba6f7"
[layout]
gaps_in = 6
gaps_out = 12
[physics]
gravity_y = 900.0
[physics.gravity]
weightless_gravity_y = -50.0
[input.keyboard]
layout = "us,ru"
[input.touchpad]
natural_scroll = true
[[binds]]
key = "Super+space"
exec = "fuzzel"
"##,
        )
        .unwrap();
        std::fs::write(
            dir.join("conf.d/extra.toml"),
            r#"
[[binds]]
key = "Super+Shift+q"
action = "quit"
[[window_rules]]
app_id = "*pavucontrol*"
floating = true
"#,
        )
        .unwrap();

        let cfg = Config::load_from_file(&dir.join("config.toml"), true).unwrap();
        assert!(cfg.general.focus_follows_mouse);
        assert_eq!(cfg.rendering.background, "#11111b");
        assert_eq!(cfg.rendering.border_floating_color, "#cba6f7");
        assert_eq!(cfg.layout.gaps_in, 6);
        assert_eq!(cfg.physics.gravity_y, 900.0);
        assert_eq!(cfg.gravity_modes.weightless_gravity_y, -50.0);
        assert_eq!(cfg.input.layout, "us,ru");
        assert!(cfg.input.resolve_for_device("Touchpad", true).natural_scroll);
        assert!(!cfg.input.resolve_for_device("Mouse", false).natural_scroll);
        assert_eq!(cfg.binds.len(), 2);
        assert_eq!(cfg.binds[1].action, Some(BindAction::Quit));
        let matched = cfg.match_window_rules("org.pulseaudio.pavucontrol", "", "", false);
        assert_eq!(matched.floating, Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_keys_produce_warnings() {
        let dir = std::env::temp_dir().join(format!("sandboxwm-warn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "typo_root = 1\n[physics]\ngrvity_y = 100.0\n",
        )
        .unwrap();
        let cfg = Config::load_from_file(&dir.join("config.toml"), true).unwrap();
        assert!(cfg.warnings.iter().any(|w| w.contains("typo_root")));
        assert!(cfg.warnings.iter().any(|w| w.contains("physics.grvity_y")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn desktop_config_round_trip_and_invalid_device_ranges() {
        let mut cfg: Config = toml::from_str(
            r#"
floating_apps = ["pavucontrol"]
[[binds]]
key = "Super+space"
command = "fuzzel"
[input]
layout = "us,ru"
options = "grp:alt_shift_toggle"
repeat_rate = -1
repeat_delay = 99999
accel_speed = nan
[outputs."DP-1"]
mode = "2560x1440@144"
scale = nan
position = [-2048, 0]
"#,
        )
        .unwrap();
        cfg.sanitize();
        assert_eq!(
            (
                cfg.input.repeat_rate,
                cfg.input.repeat_delay,
                cfg.input.accel_speed
            ),
            (0, 5000, 0.0)
        );
        assert_eq!(cfg.outputs["DP-1"].scale, 1.0);
        assert_eq!(cfg.outputs["DP-1"].position, Some([-2048, 0]));
        let loaded: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(loaded.binds[0].exec.as_deref(), Some("fuzzel"));
        assert_eq!(loaded.input.layout, "us,ru");
    }

    #[test]
    fn shipped_config_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("config");
        let cfg = if dir.join("config.toml").is_file() {
            Config::load_from_file(&dir.join("config.toml"), true).unwrap()
        } else {
            Config::load_from_dir(&dir).unwrap()
        };
        assert_eq!(cfg.workspaces.count, 5);
        assert!(cfg.warnings.is_empty(), "warnings: {:?}", cfg.warnings);
    }

    #[test]
    fn sanitize_fixes_inverted_zoom_and_digits() {
        let mut cfg = Config::default();
        cfg.physics.zoom_min = 5.0;
        cfg.physics.zoom_max = 0.5;
        cfg.workspaces.count = 0;
        cfg.sanitize();
        assert!(cfg.physics.zoom_min <= cfg.physics.zoom_max);
        assert_eq!(cfg.workspaces.count, 1);
        assert!(ControlsConfig::matches_digit_key("1", 2));
        assert!(ControlsConfig::matches_digit_key("0", 11));
        assert!(!ControlsConfig::matches_digit_key("1", 3));
        assert!(!ControlsConfig::matches_digit_key("q", 16));
    }

    #[test]
    fn colors() {
        assert_eq!(parse_color("#ff0000"), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(parse_color("00ff0080")[3], 128.0 / 255.0);
        assert_eq!(parse_color("bogus"), [1.0; 4]);
    }

    #[test]
    fn overrides() {
        let mut cfg = Config::default();
        cfg.window_props.apps.insert(
            "Firefox".into(),
            WindowOverride {
                weight: Some(3.0),
                ..Default::default()
            },
        );
        assert_eq!(cfg.window_override("firefox").weight, Some(3.0));
        assert_eq!(cfg.window_override("foot").weight, Some(1.0));
    }
}
