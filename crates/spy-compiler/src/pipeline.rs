use std::env;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use spy_codegen::{generate_rust_with_options, CodegenOptions, GeneratedArtifact};
use spy_parser::{parse_source, ParsedProgram};
use spy_runtime::CompatibilityStatus;

use crate::env::{find_cargo_path, find_rustc_path, inspect_python_build_environment};
use crate::CompilerError;

/// Options controlling `spy build` and `spy run`.
#[derive(Debug, Clone, Default)]
pub struct BuildOptions {
    pub release: bool,
    pub output: Option<PathBuf>,
    pub edition: Option<String>,
    /// Defer CPython initialization and `use python::...;` imports until first use.
    pub lazy_imports: bool,
    /// Enable host-CPU vector/SIMD tuning (`-C target-cpu=native`) on release builds.
    pub native_cpu: bool,
}

/// Result of compiling a `.rs` file through SPY.
#[derive(Debug, Clone)]
pub struct CompileResult {
    pub input_path: PathBuf,
    pub output_binary: PathBuf,
    pub generated: GeneratedArtifact,
}

#[derive(Clone)]
struct PythonBuildEnv {
    python_exe: PathBuf,
    lib_dir: Option<PathBuf>,
    needs_forward_compat: bool,
    is_venv: bool,
    site_packages: Vec<PathBuf>,
}

/// Parses a `.rs` source file into the Phase 4 SPY AST without lowering or invoking `rustc`.
pub fn parse_file(input_path: &Path) -> Result<ParsedProgram, CompilerError> {
    let source = fs::read_to_string(input_path).map_err(|err| CompilerError::ReadSource {
        path: input_path.to_path_buf(),
        source: err,
    })?;
    Ok(parse_source(&source)?)
}

/// Parses and translates a `.rs` source file with explicit laziness without invoking `rustc` or `cargo`.
pub fn parse_and_translate_with_lazy(
    input_path: &Path,
    lazy_imports: bool,
) -> Result<(ParsedProgram, GeneratedArtifact), CompilerError> {
    let parsed = parse_file(input_path)?;
    let options = CodegenOptions {
        source_name: Some(input_path.display().to_string()),
        lazy_imports,
        ..Default::default()
    };
    let generated = generate_rust_with_options(&parsed, &options)?;
    Ok((parsed, generated))
}

/// Parses and translates a `.rs` source file without invoking `rustc` or `cargo`.
pub fn parse_and_translate(
    input_path: &Path,
) -> Result<(ParsedProgram, GeneratedArtifact), CompilerError> {
    parse_and_translate_with_lazy(input_path, false)
}

/// Type-checks a `.rs` file without leaving build artifacts behind.
pub fn check_file(
    input_path: &Path,
    edition: Option<&str>,
) -> Result<GeneratedArtifact, CompilerError> {
    let (parsed, generated) = parse_and_translate(input_path)?;
    let edition = edition.unwrap_or("2024");
    let orig_label = input_path.display().to_string();

    if !generated.requires_python_runtime {
        let rustc = require_rustc()?;
        let temp = TempDir::new("spy-check")?;
        let src_file = temp.path().join(source_filename(input_path));
        let out_meta = temp.path().join("libcheck.rmeta");
        fs::write(&src_file, &generated.rust_source)?;

        let output = Command::new(&rustc)
            .arg("--edition")
            .arg(edition)
            .arg("--crate-type")
            .arg("bin")
            .arg("--emit=metadata")
            .arg(&src_file)
            .arg("-o")
            .arg(&out_meta)
            .output()?;

        if !output.status.success() {
            let raw = String::from_utf8_lossy(&output.stderr);
            let src_hint = src_file.display().to_string();
            let stderr = generated.source_map.rewrite_compiler_stderr(
                &raw,
                &[src_hint.as_str()],
                &parsed.source,
                &orig_label,
            );
            return Err(CompilerError::RustcFailed { stderr });
        }
        return Ok(generated);
    }

    let runner =
        prepare_python_cargo_project(input_path, &parsed, &generated, edition, false, false)?;
    let output = runner.cargo_command("check").output()?;
    if !output.status.success() {
        let raw = String::from_utf8_lossy(&output.stderr);
        let main_hint = runner.main_rs_path.display().to_string();
        let stderr = runner.generated.source_map.rewrite_compiler_stderr(
            &raw,
            &[main_hint.as_str(), "src/main.rs"],
            &parsed.source,
            &orig_label,
        );
        return Err(CompilerError::CargoFailed { stderr });
    }

    Ok(runner.generated)
}

/// Compiles a `.rs` file into an executable binary.
pub fn build_file(
    input_path: &Path,
    options: &BuildOptions,
) -> Result<CompileResult, CompilerError> {
    let (parsed, generated) = parse_and_translate_with_lazy(input_path, options.lazy_imports)?;
    let edition = options.edition.as_deref().unwrap_or("2024");
    let orig_label = input_path.display().to_string();

    let output_binary = match &options.output {
        Some(path) => path.clone(),
        None => default_output_path(input_path)?,
    };
    if let Some(parent) = output_binary.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let final_generated = if !generated.requires_python_runtime {
        let rustc = require_rustc()?;
        let temp = TempDir::new("spy-build")?;
        let src_file = temp.path().join(source_filename(input_path));
        fs::write(&src_file, &generated.rust_source)?;
        compile_with_rustc(
            &rustc,
            &src_file,
            &output_binary,
            options.release,
            options.native_cpu,
            edition,
            &generated,
            &parsed.source,
            &orig_label,
        )?;
        generated
    } else {
        let runner = prepare_python_cargo_project(
            input_path,
            &parsed,
            &generated,
            edition,
            options.lazy_imports,
            options.native_cpu,
        )?;
        let built_bin = runner.build(options.release, &parsed.source, &orig_label)?;
        fs::copy(&built_bin, &output_binary)?;
        runner.generated
    };

    Ok(CompileResult {
        input_path: input_path.to_path_buf(),
        output_binary,
        generated: final_generated,
    })
}

/// Compiles a `.rs` file (reusing a content-hashed binary cache when unchanged) and runs it,
/// returning its exit code.
pub fn run_file(
    input_path: &Path,
    options: &BuildOptions,
    program_args: &[String],
) -> Result<i32, CompilerError> {
    let (parsed, generated) = parse_and_translate_with_lazy(input_path, options.lazy_imports)?;
    let edition = options.edition.as_deref().unwrap_or("2024");
    let orig_label = input_path.display().to_string();
    let pkg_name = sanitize_package_name(input_path);

    if !generated.requires_python_runtime {
        let cache_key = hash_run_key(
            &generated.rust_source,
            edition,
            options.release,
            options.lazy_imports,
            options.native_cpu,
            None,
            None,
        );
        let cached_opt = cached_bin_path(&pkg_name, cache_key);
        if let Some(ref cached) = cached_opt
            && cached.is_file()
        {
            let status = Command::new(cached).args(program_args).status()?;
            return Ok(status.code().unwrap_or(1));
        }
        let rustc = require_rustc()?;
        let temp = TempDir::new("spy-run")?;
        let src_file = temp.path().join(source_filename(input_path));
        let bin_path = temp.path().join(&pkg_name);
        fs::write(&src_file, &generated.rust_source)?;
        compile_with_rustc(
            &rustc,
            &src_file,
            &bin_path,
            options.release,
            options.native_cpu,
            edition,
            &generated,
            &parsed.source,
            &orig_label,
        )?;
        if let Some(ref cached) = cached_opt {
            store_cached_bin(&bin_path, cached);
        }
        let status = Command::new(&bin_path).args(program_args).status()?;
        return Ok(status.code().unwrap_or(1));
    }

    let py_env = resolve_python_env()?;
    let spy_runtime_dir = locate_spy_runtime_dir()?;
    let cache_key = hash_run_key(
        &generated.rust_source,
        edition,
        options.release,
        options.lazy_imports,
        options.native_cpu,
        Some(&py_env.python_exe),
        Some(&spy_runtime_dir),
    );
    let cached_opt = cached_bin_path(&pkg_name, cache_key);
    let (exec_bin, _guard_runner) = if let Some(ref cached) = cached_opt
        && cached.is_file()
    {
        (cached.clone(), None)
    } else {
        let runner = prepare_python_cargo_project_with_env(
            input_path,
            &parsed,
            &generated,
            edition,
            options.lazy_imports,
            options.native_cpu,
            py_env.clone(),
            spy_runtime_dir,
        )?;
        let built_bin = runner.build(options.release, &parsed.source, &orig_label)?;
        if let Some(ref cached) = cached_opt {
            store_cached_bin(&built_bin, cached);
        }
        let local_bin = runner
            .project_dir
            .path()
            .join(format!("{}-{}.run", runner.pkg_name, std::process::id()));
        fs::copy(&built_bin, &local_bin)?;
        (local_bin, Some(runner))
    };

    let mut cmd = Command::new(&exec_bin);
    cmd.args(program_args);
    if let Some(lib_dir) = &py_env.lib_dir {
        let joined = prepend_ld_library_path(lib_dir);
        cmd.env("LD_LIBRARY_PATH", joined);
    }
    if py_env.is_venv
        && !py_env.site_packages.is_empty()
        && let Ok(joined) = env::join_paths(&py_env.site_packages)
    {
        cmd.env("SPY_SITE_PACKAGES", joined);
    }
    let status = cmd.status()?;
    Ok(status.code().unwrap_or(1))
}

struct PreparedCargoRunner {
    project_dir: ProjectDir,
    cargo_path: PathBuf,
    manifest_path: PathBuf,
    main_rs_path: PathBuf,
    target_dir: PathBuf,
    pkg_name: String,
    py_env: PythonBuildEnv,
    generated: GeneratedArtifact,
}

impl PreparedCargoRunner {
    fn cargo_command(&self, subcommand: &str) -> Command {
        let mut cmd = Command::new(&self.cargo_path);
        if let Some(manifest_dir) = self.manifest_path.parent() {
            cmd.current_dir(manifest_dir);
        }
        cmd.arg(subcommand)
            .arg("--offline")
            .arg("--manifest-path")
            .arg(&self.manifest_path)
            .env("CARGO_TARGET_DIR", &self.target_dir)
            .env("PYO3_PYTHON", &self.py_env.python_exe);
        if self.py_env.needs_forward_compat {
            cmd.env("PYO3_USE_ABI3_FORWARD_COMPATIBILITY", "1");
        }
        cmd
    }

    fn build(
        &self,
        release: bool,
        original_source: &str,
        orig_label: &str,
    ) -> Result<PathBuf, CompilerError> {
        let mut cmd = self.cargo_command("build");
        if release {
            cmd.arg("--release");
        }
        let output = cmd.output()?;
        if !output.status.success() {
            let raw = String::from_utf8_lossy(&output.stderr);
            let main_hint = self.main_rs_path.display().to_string();
            let stderr = self.generated.source_map.rewrite_compiler_stderr(
                &raw,
                &[main_hint.as_str(), "src/main.rs"],
                original_source,
                orig_label,
            );
            return Err(CompilerError::CargoFailed { stderr });
        }
        let profile = if release { "release" } else { "debug" };
        Ok(self.target_dir.join(profile).join(&self.pkg_name))
    }
}

fn prepare_python_cargo_project(
    input_path: &Path,
    parsed: &ParsedProgram,
    initial_generated: &GeneratedArtifact,
    edition: &str,
    lazy_imports: bool,
    native_cpu: bool,
) -> Result<PreparedCargoRunner, CompilerError> {
    let py_env = resolve_python_env()?;
    let spy_runtime_dir = locate_spy_runtime_dir()?;
    prepare_python_cargo_project_with_env(
        input_path,
        parsed,
        initial_generated,
        edition,
        lazy_imports,
        native_cpu,
        py_env,
        spy_runtime_dir,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_python_cargo_project_with_env(
    input_path: &Path,
    parsed: &ParsedProgram,
    initial_generated: &GeneratedArtifact,
    edition: &str,
    lazy_imports: bool,
    native_cpu: bool,
    py_env: PythonBuildEnv,
    spy_runtime_dir: PathBuf,
) -> Result<PreparedCargoRunner, CompilerError> {
    let cargo_path = require_cargo()?;
    let target_dir = spy_target_cache_dir()?;

    // When compiling against a virtual environment, bake its `site-packages` into startup
    // so both `spy run` and standalone `spy build` binaries resolve third-party packages.
    let generated = if py_env.is_venv && !py_env.site_packages.is_empty() {
        let venv_site_packages = py_env
            .site_packages
            .iter()
            .filter_map(|p| p.to_str().map(str::to_owned))
            .collect();
        generate_rust_with_options(
            parsed,
            &CodegenOptions {
                source_name: Some(input_path.display().to_string()),
                venv_site_packages,
                lazy_imports,
            },
        )?
    } else {
        initial_generated.clone()
    };

    let pkg_name = sanitize_package_name(input_path);
    let path_key = fnv1a_bytes(input_path.to_string_lossy().as_bytes());
    let project_dir = ProjectDir::acquire(&format!("{pkg_name}-{path_key:08x}"))?;
    let src_dir = project_dir.path().join("src");
    fs::create_dir_all(&src_dir)?;
    let main_rs_path = src_dir.join("main.rs");
    write_if_changed(&main_rs_path, generated.rust_source.as_bytes())?;

    let runtime_escaped = toml_string(&spy_runtime_dir.display().to_string());
    let manifest_text = format!(
        "[workspace]\n\n[package]\nname = {pkg:?}\nversion = \"0.1.0\"\nedition = {edition:?}\n\n[dependencies]\nspy-runtime = {{ path = {runtime_escaped} }}\n\n[profile.release]\nopt-level = 3\nlto = \"thin\"\ncodegen-units = 1\nstrip = \"symbols\"\n",
        pkg = pkg_name
    );
    let manifest_path = project_dir.path().join("Cargo.toml");
    write_if_changed(&manifest_path, manifest_text.as_bytes())?;

    if let Some(workspace_lock) = spy_runtime_dir
        .parent()
        .and_then(|p| p.parent())
        .map(|root| root.join("Cargo.lock"))
        .filter(|p| p.is_file())
        && let Ok(lock_bytes) = fs::read(workspace_lock)
    {
        let _ = write_if_changed(&project_dir.path().join("Cargo.lock"), &lock_bytes);
    }

    let mut flags: Vec<String> = Vec::new();
    if cfg!(unix)
        && let Some(lib_dir) = &py_env.lib_dir
    {
        flags.push("\"-C\"".to_owned());
        flags.push(toml_string(&format!(
            "link-arg=-Wl,-rpath,{}",
            lib_dir.display()
        )));
    }
    if native_cpu {
        flags.push("\"-C\"".to_owned());
        flags.push("\"target-cpu=native\"".to_owned());
    }
    let dot_cargo = project_dir.path().join(".cargo");
    let cfg_path = dot_cargo.join("config.toml");
    if !flags.is_empty() {
        fs::create_dir_all(&dot_cargo)?;
        let cfg_text = format!("[build]\nrustflags = [{}]\n", flags.join(", "));
        write_if_changed(&cfg_path, cfg_text.as_bytes())?;
    } else if cfg_path.exists() {
        let _ = fs::remove_file(&cfg_path);
    }

    Ok(PreparedCargoRunner {
        project_dir,
        cargo_path,
        manifest_path,
        main_rs_path,
        target_dir,
        pkg_name,
        py_env,
        generated,
    })
}

fn resolve_python_env() -> Result<PythonBuildEnv, CompilerError> {
    let (python_reports, preferred_python_index) = inspect_python_build_environment();
    let Some(idx) = preferred_python_index else {
        return Err(CompilerError::NoCompatiblePython {
            detail: "no Python 3 installation found (run `spy doctor` for details)".to_owned(),
        });
    };
    let best = &python_reports[idx];
    if !matches!(
        best.status,
        CompatibilityStatus::Ready | CompatibilityStatus::ReadyWithForwardCompat
    ) {
        return Err(CompilerError::NoCompatiblePython {
            detail: format!(
                "preferred Python `{}` is `{}` ({}); run `spy doctor` to inspect prerequisites",
                best.python.executable.display(),
                best.status.label(),
                best.notes.join("; ")
            ),
        });
    }

    Ok(PythonBuildEnv {
        python_exe: best.python.executable.clone(),
        lib_dir: best.python.lib_dir.clone(),
        needs_forward_compat: best.status == CompatibilityStatus::ReadyWithForwardCompat,
        is_venv: best.python.is_venv,
        site_packages: best.python.site_packages.clone(),
    })
}

fn locate_spy_runtime_dir() -> Result<PathBuf, CompilerError> {
    if let Some(env_path) = env::var_os("SPY_RUNTIME_PATH") {
        let p = PathBuf::from(env_path);
        if p.join("Cargo.toml").is_file() {
            return Ok(p);
        }
    }

    if let Ok(cwd) = env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join("crates/spy-runtime");
            if candidate.join("Cargo.toml").is_file() {
                return Ok(candidate);
            }
        }
    }

    let manifest_fallback = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|p| p.join("spy-runtime"));
    if let Some(p) = manifest_fallback
        && p.join("Cargo.toml").is_file()
    {
        return Ok(p);
    }

    Err(CompilerError::MissingSpyRuntimeCrate)
}

fn spy_target_cache_dir() -> Result<PathBuf, CompilerError> {
    if let Some(dir) = env::var_os("SPY_TARGET_DIR") {
        let path = PathBuf::from(dir);
        fs::create_dir_all(&path)?;
        return Ok(path);
    }

    let cache_base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    if let Some(base) = cache_base {
        let candidate = base.join("spy/target");
        if fs::create_dir_all(&candidate).is_ok() {
            return Ok(candidate);
        }
    }

    let fallback = env::temp_dir().join("spy-cargo-target");
    fs::create_dir_all(&fallback)?;
    Ok(fallback)
}

fn sanitize_package_name(input_path: &Path) -> String {
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("spy_app");
    let mut cleaned = String::from("spy_");
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            cleaned.push(ch.to_ascii_lowercase());
        } else {
            cleaned.push('_');
        }
    }
    cleaned
}

fn toml_string(value: &str) -> String {
    format!("{value:?}")
}

fn prepend_ld_library_path(dir: &Path) -> std::ffi::OsString {
    let mut paths = vec![dir.to_path_buf()];
    if let Some(existing) = env::var_os("LD_LIBRARY_PATH") {
        paths.extend(env::split_paths(&existing));
    }
    env::join_paths(paths).unwrap_or_else(|_| dir.as_os_str().to_os_string())
}

fn require_rustc() -> Result<PathBuf, CompilerError> {
    find_rustc_path().ok_or(CompilerError::MissingRustc)
}

fn require_cargo() -> Result<PathBuf, CompilerError> {
    find_cargo_path().ok_or(CompilerError::MissingCargo)
}

#[allow(clippy::too_many_arguments)]
fn compile_with_rustc(
    rustc: &Path,
    source_path: &Path,
    output_path: &Path,
    release: bool,
    native_cpu: bool,
    edition: &str,
    generated: &GeneratedArtifact,
    original_source: &str,
    orig_label: &str,
) -> Result<(), CompilerError> {
    let mut cmd = Command::new(rustc);
    cmd.arg("--edition").arg(edition);
    if release {
        cmd.arg("-C").arg("opt-level=3");
        cmd.arg("-C").arg("strip=symbols");
        if native_cpu {
            cmd.arg("-C").arg("target-cpu=native");
        }
    }
    let output = cmd.arg(source_path).arg("-o").arg(output_path).output()?;
    if !output.status.success() {
        let raw = String::from_utf8_lossy(&output.stderr);
        let src_hint = source_path.display().to_string();
        let stderr = generated.source_map.rewrite_compiler_stderr(
            &raw,
            &[src_hint.as_str()],
            original_source,
            orig_label,
        );
        return Err(CompilerError::RustcFailed { stderr });
    }
    Ok(())
}

fn source_filename(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("main.rs")
        .to_owned()
}

fn default_output_path(input_path: &Path) -> Result<PathBuf, CompilerError> {
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| CompilerError::InvalidInputPath {
            path: input_path.to_path_buf(),
        })?;
    Ok(std::env::current_dir()?.join(stem))
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Result<Self, CompilerError> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Persistent cached Cargo staging directory (so Cargo reuses fingerprints across warm builds)
/// with lock-file concurrency safety falling back to an ephemeral [`TempDir`] when contended.
enum ProjectDir {
    Persistent { dir: PathBuf, lock_file: PathBuf },
    Temp(TempDir),
}

impl ProjectDir {
    fn acquire(key: &str) -> Result<Self, CompilerError> {
        if let Some(root) = spy_cache_root() {
            let dir = root.join("projects").join(key);
            if fs::create_dir_all(&dir).is_ok() {
                let lock_file = dir.join(".spy-lock");
                if OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&lock_file)
                    .is_ok()
                {
                    return Ok(Self::Persistent { dir, lock_file });
                }
            }
        }
        Ok(Self::Temp(TempDir::new("spy-cargo")?))
    }

    fn path(&self) -> &Path {
        match self {
            Self::Persistent { dir, .. } => dir,
            Self::Temp(t) => t.path(),
        }
    }
}

impl Drop for ProjectDir {
    fn drop(&mut self) {
        if let Self::Persistent { dir, lock_file } = self {
            let run_suffix = format!("-{}.run", std::process::id());
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    if entry.file_name().to_string_lossy().ends_with(&run_suffix) {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            let _ = fs::remove_file(lock_file);
        }
    }
}

fn write_if_changed(path: &Path, contents: &[u8]) -> Result<(), CompilerError> {
    if let Ok(existing) = fs::read(path)
        && existing == contents
    {
        return Ok(());
    }
    fs::write(path, contents)?;
    Ok(())
}

fn spy_cache_root() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("SPY_TARGET_DIR") {
        return PathBuf::from(dir).parent().map(Path::to_path_buf);
    }
    let base = env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
    let root = base.join("spy");
    fs::create_dir_all(&root).ok()?;
    Some(root)
}

fn cached_bin_path(pkg_name: &str, key: u64) -> Option<PathBuf> {
    let bins = spy_cache_root()?.join("bins");
    fs::create_dir_all(&bins).ok()?;
    Some(bins.join(format!("{pkg_name}-{key:016x}")))
}

fn store_cached_bin(built: &Path, dest: &Path) {
    let tmp = dest.with_extension(format!("tmp.{}", std::process::id()));
    if fs::copy(built, &tmp).is_ok() {
        let _ = fs::rename(&tmp, dest);
        let _ = fs::remove_file(&tmp);
    }
}

fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn fnv1a_update(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100000001b3);
    }
}

fn hash_file_mtime(h: &mut u64, path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        fnv1a_update(h, &meta.len().to_le_bytes());
        if let Ok(m) = meta.modified()
            && let Ok(dur) = m.duration_since(UNIX_EPOCH)
        {
            fnv1a_update(h, &dur.as_nanos().to_le_bytes());
        }
    }
}

fn hash_run_key(
    rust_source: &str,
    edition: &str,
    release: bool,
    lazy_imports: bool,
    native_cpu: bool,
    python_exe: Option<&Path>,
    spy_runtime_dir: Option<&Path>,
) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    fnv1a_update(&mut h, b"spy-cache-v2");
    fnv1a_update(&mut h, rust_source.as_bytes());
    fnv1a_update(&mut h, &[0]);
    fnv1a_update(&mut h, edition.as_bytes());
    fnv1a_update(&mut h, &[release as u8, lazy_imports as u8, native_cpu as u8]);
    if let Some(py) = python_exe {
        fnv1a_update(&mut h, py.to_string_lossy().as_bytes());
    }
    if let Some(rt) = spy_runtime_dir {
        fnv1a_update(&mut h, rt.to_string_lossy().as_bytes());
        hash_file_mtime(&mut h, &rt.join("Cargo.toml"));
        for name in ["lib.rs", "runtime.rs", "buffer.rs", "parallel.rs", "prelude.rs"] {
            hash_file_mtime(&mut h, &rt.join("src").join(name));
        }
    }
    if let Ok(exe) = env::current_exe() {
        hash_file_mtime(&mut h, &exe);
    }
    h
}
