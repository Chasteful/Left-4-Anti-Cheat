//! L4AC build tool.
//!
//! A dependency-free replacement for a pile of .bat files. It plays the role
//! Gradle plays for a Kotlin project: one command discovers/downloads what the
//! build needs, then compiles the parts that changed.
//!
//! ```text
//! cargo run -p xtask -- doctor     what is installed, what is missing
//! cargo run -p xtask -- deps       clone/lock the SDKs into sdks/
//! cargo run -p xtask -- build      web -> rust -> cpp -> dist/
//! cargo run -p xtask -- dist       alias of build
//! cargo run -p xtask -- package    build + dist/l4ac-<version>.zip
//! cargo run -p xtask -- test       cargo test + replay a recorded session
//! cargo run -p xtask -- verify     replay cases (the CI gate)
//! cargo run -p xtask -- fixture    cut cases out of a capture, refresh the index
//! cargo run -p xtask -- dev        build/deploy/feed/stop/log/rcon, one verb each
//! cargo run -p xtask -- install    copy the release files onto a L4D2 server
//! cargo run -p xtask -- clean      remove build output (never the SDKs)
//! ```
//!
//! Exit codes: 0 ok, 1 failure, 2 missing toolchain/dependency (actionable).

mod cases;
mod dev;

use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

const HL2SDK_URL: &str = "https://github.com/alliedmodders/hl2sdk.git";
const METAMOD_URL: &str = "https://github.com/alliedmodders/metamod-source.git";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let task = args
        .first()
        .map(|s| s.as_str())
        .unwrap_or("help")
        .to_string();
    let rest: Vec<String> = args.iter().skip(1).cloned().collect();

    let result = match task.as_str() {
        "help" | "-h" | "--help" => {
            print_help();
            Ok(())
        }
        "doctor" => cmd_doctor(),
        "deps" => cmd_deps(&rest),
        "build" | "dist" => cmd_build(&rest),
        "app" => cmd_app(&rest),
        "package" => cmd_package(&rest),
        "test" => cmd_test(&rest),
        "verify" => cases::cmd_verify(&rest),
        "fixture" => cases::cmd_fixture(&rest),
        "dev" => dev::cmd_dev(&rest),
        "install" => cmd_install(&rest),
        "clean" => cmd_clean(),
        "ide" => cmd_ide(),
        other => Err(Fail::Usage(format!("unknown task `{other}` (try: doctor)"))),
    };

    match result {
        Ok(()) => ExitCode::from(0),
        Err(Fail::Usage(m)) => {
            eprintln!("\n  x {m}\n");
            print_help();
            ExitCode::from(1)
        }
        Err(Fail::Error(m)) => {
            eprintln!("\n  x {m}\n");
            ExitCode::from(1)
        }
        Err(Fail::Missing(m)) => {
            eprintln!("\n  x missing: {m}\n");
            ExitCode::from(2)
        }
    }
}

// ---------------------------------------------------------------------------
// errors / logging
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Fail {
    /// Bad command line.
    Usage(String),
    /// Something ran and failed.
    Error(String),
    /// A tool or pinned dependency is not present; tell the user how to fix it.
    Missing(String),
}

type R<T> = Result<T, Fail>;

fn step(msg: &str) {
    println!("\n:: {msg}");
}

fn info(msg: &str) {
    println!("   {msg}");
}

fn ok(msg: &str) {
    println!("   ok  {msg}");
}

fn warn(msg: &str) {
    println!("   !!  {msg}");
}

// ---------------------------------------------------------------------------
// repo / config
// ---------------------------------------------------------------------------

struct Repo {
    root: PathBuf,
    cfg: HashMap<String, String>,
}

impl Repo {
    fn find() -> R<Repo> {
        let mut dir = env::current_dir().map_err(|e| Fail::Error(format!("cwd: {e}")))?;
        loop {
            if dir.join("build.toml").is_file() && dir.join("xtask").is_dir() {
                let cfg = load_config(&dir.join("build.toml"))?;
                return Ok(Repo { root: dir, cfg });
            }
            if !dir.pop() {
                return Err(Fail::Error(
                    "not inside the L4AC repository (no build.toml found). cd to the repo root."
                        .into(),
                ));
            }
        }
    }

    fn get(&self, key: &str, default: &str) -> String {
        self.cfg
            .get(key)
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    /// Resolve a config path: absolute stays, relative is against the repo root.
    fn path(&self, key: &str, default: &str) -> PathBuf {
        let raw = self.get(key, default);
        let p = PathBuf::from(raw);
        if p.is_absolute() {
            p
        } else {
            self.root.join(p)
        }
    }

    fn sdk_dir(&self) -> PathBuf {
        self.path("sdk.dir", "sdks")
    }
    fn hl2sdk(&self) -> PathBuf {
        self.sdk_dir().join("hl2sdk-l4d2")
    }
    fn metamod(&self) -> PathBuf {
        self.sdk_dir().join("metamod")
    }
    fn dist(&self) -> PathBuf {
        self.root.join("dist")
    }
}

/// Minimal `key = value` / `[section]` reader -- the same subset the detector's
/// config parser understands, so there is only one config dialect to learn.
fn load_config(path: &Path) -> R<HashMap<String, String>> {
    let text =
        fs::read_to_string(path).map_err(|e| Fail::Error(format!("{}: {e}", path.display())))?;
    let mut out = HashMap::new();
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = format!("{}.{}", section, k.trim());
        let mut val = v.trim().to_string();
        if let Some(s) = val.strip_prefix('"') {
            val = s.strip_suffix('"').unwrap_or(s).to_string();
        } else if let Some(s) = val.strip_prefix('[') {
            // arrays are only used for path/lib lists: keep them comma separated
            val = s.trim_end_matches(']').to_string();
        }
        out.insert(key, val);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// process helpers
// ---------------------------------------------------------------------------

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> R<Out> {
    let program = program.as_ref();
    let mut cmd = Command::new(program);
    cmd.args(args);
    let out = cmd
        .output()
        .map_err(|e| Fail::Error(format!("cannot run `{}`: {e}", program.to_string_lossy())))?;
    Ok(Out {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Run a program with inherited stdio (so the user sees compiler output).
fn run_live(program: impl AsRef<std::ffi::OsStr>, args: &[OsString], cwd: &Path) -> R<()> {
    run_live_with_env(program, args, cwd, &[])
}

fn run_live_with_env(
    program: impl AsRef<std::ffi::OsStr>,
    args: &[OsString],
    cwd: &Path,
    envs: &[(OsString, OsString)],
) -> R<()> {
    let program = program.as_ref();
    info(&format!(
        "$ {} {}",
        program.to_string_lossy(),
        join_args(args)
    ));
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let status = cmd
        .status()
        .map_err(|e| Fail::Error(format!("cannot run `{}`: {e}", program.to_string_lossy())))?;
    if !status.success() {
        return Err(Fail::Error(format!(
            "`{}` failed ({})",
            program.to_string_lossy(),
            status
        )));
    }
    Ok(())
}

fn join_args(args: &[OsString]) -> String {
    args.iter()
        .map(|a| {
            let s = a.to_string_lossy().into_owned();
            if s.contains(' ') {
                format!("\"{s}\"")
            } else {
                s
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn os(s: impl Into<String>) -> OsString {
    OsString::from(s.into())
}

/// Looks a tool up on PATH, then in the usual per-user install roofs.
///
/// A bare `npm -g` on Windows drops three shims next to each other: `pnpm`
/// (a POSIX shell script with no extension), `pnpm.cmd` (the one that
/// actually works) and `pnpm.ps1`. Picking the extensionless one yields
/// "不是有效的 Win32 应用程序 (os error 193)", so the extension order below
/// matters: `.exe` / `.cmd` win over the bare name.
fn which(name: &str) -> Option<PathBuf> {
    let exts: Vec<&str> = if cfg!(windows) {
        vec![".exe", ".cmd", ".bat", ""]
    } else {
        vec![""]
    };
    let path = env::var_os("PATH").unwrap_or_default();
    for dir in env::split_paths(&path) {
        for ext in &exts {
            let cand = dir.join(format!("{name}{ext}"));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let home = env::var_os("USERPROFILE").map(PathBuf::from);
    let mut guesses: Vec<PathBuf> = Vec::new();
    if let Some(h) = &home {
        guesses.push(h.join(".cargo/bin").join(format!("{name}.exe")));
        guesses.push(h.join("AppData/Roaming/npm").join(format!("{name}.cmd")));
        guesses.push(h.join("AppData/Local/pnpm").join(format!("{name}.cmd")));
    }
    if let Some(pf) = env::var_os("ProgramFiles") {
        guesses.push(PathBuf::from(pf).join("nodejs").join(format!("{name}.exe")));
    }
    guesses.push(PathBuf::from(format!(
        r"C:\Program Files\nodejs\{name}.exe"
    )));
    guesses.into_iter().find(|p| p.is_file())
}

fn home_dir() -> PathBuf {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `~/.cargo/bin` is not always on PATH (fresh rustup install with the shell
/// not restarted yet), so look there before declaring cargo missing.
fn cargo_exe() -> Option<PathBuf> {
    if let Some(p) = which("cargo") {
        return Some(p);
    }
    let p = home_dir().join(".cargo/bin/cargo.exe");
    p.is_file().then_some(p)
}

/// vswhere is the supported way to find Visual Studio on Windows.
fn vswhere() -> Option<PathBuf> {
    let pf86 = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let p = pf86.join("Microsoft Visual Studio/Installer/vswhere.exe");
    p.is_file().then_some(p)
}

fn vcvars(arch: &str) -> Option<PathBuf> {
    let root = env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files (x86)"));
    let stamp = if arch == "x64" {
        "vcvars64.bat"
    } else {
        "vcvars32.bat"
    };
    for ed in ["2022", "2019"] {
        let p = root
            .join(format!(
                "Microsoft Visual Studio/{ed}/BuildTools/VC/Auxiliary/Build"
            ))
            .join(stamp);
        if p.is_file() {
            return Some(p);
        }
        let p = root
            .join(format!(
                "Microsoft Visual Studio/{ed}/Community/VC/Auxiliary/Build"
            ))
            .join(stamp);
        if p.is_file() {
            return Some(p);
        }
    }
    // last resort: ask vswhere for any product's install path
    if let Some(vs) = vswhere() {
        let out = run(
            &vs,
            &["-latest", "-products", "*", "-property", "installationPath"],
        )
        .ok()?;
        let dir = out.stdout.trim().lines().next()?.to_string();
        if !dir.is_empty() {
            let sub = if arch == "x64" {
                "vcvars64.bat"
            } else {
                "vcvars32.bat"
            };
            let p = PathBuf::from(dir).join("VC/Auxiliary/Build").join(sub);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn kind_of(path: &Path) -> u64 {
    use std::os::windows::fs::MetadataExt;
    match fs::metadata(path) {
        Ok(m) => {
            let mft = m.last_write_time();
            if m.is_dir() {
                mft.max(walk_mtime(path))
            } else {
                mft
            }
        }
        Err(_) => 0,
    }
}

fn walk_mtime(dir: &Path) -> u64 {
    fn rec(dir: &Path, acc: &mut u64) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = e.metadata() else { continue };
            use std::os::windows::fs::MetadataExt;
            *acc = (*acc).max(m.last_write_time());
            if m.is_dir() {
                rec(&p, acc);
            }
        }
    }
    let mut acc = 0;
    rec(dir, &mut acc);
    acc
}

/// True when a replay corpus has at least one recording (`*.jsonl`).
fn has_recordings(dir: &Path) -> bool {
    let mut rec = Vec::new();
    collect_recordings(dir, &mut rec);
    !rec.is_empty()
}

fn collect_recordings(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_recordings(&p, out);
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
        {
            out.push(p);
        }
    }
    out.sort();
}

fn is_stale(output: &Path, inputs: &[PathBuf]) -> bool {
    if !output.is_file() {
        return true;
    }
    let out = kind_of(output);
    inputs.iter().any(|i| i.is_file() && kind_of(i) > out)
}

fn newer_exists(dir: &Path, reference: &Path) -> bool {
    !is_stale(reference, &[dir.to_path_buf()])
}

// ---------------------------------------------------------------------------
// doctor
// ---------------------------------------------------------------------------

fn cmd_doctor() -> R<()> {
    let repo = Repo::find()?;
    step("toolchains");
    let mut hard_missing: Vec<&str> = Vec::new();

    match cargo_exe() {
        Some(p) => {
            let v = run(&p, &["--version"])
                .map(|o| o.stdout.trim().to_string())
                .unwrap_or_default();
            ok(&format!("cargo  {v}  ({})", p.display()));
        }
        None => {
            warn("cargo / rustc not found -> https://rustup.rs  (tick: MSVC toolchain)");
            hard_missing.push("rust");
        }
    }
    match which("node") {
        Some(p) => {
            let v = run(&p, &["--version"])
                .map(|o| o.stdout.trim().to_string())
                .unwrap_or_default();
            ok(&format!("node   {v}  ({})", p.display()));
        }
        None => {
            warn("node not found -> https://nodejs.org (18 or newer)");
            hard_missing.push("node");
        }
    }
    match (which("pnpm"), which("corepack")) {
        (Some(p), _) => {
            let v = run(&p, &["--version"])
                .map(|o| o.stdout.trim().to_string())
                .unwrap_or_default();
            ok(&format!("pnpm   {v}  ({})", p.display()));
        }
        (None, Some(c)) => ok(&format!("pnpm   via corepack ({})", c.display())),
        (None, None) => {
            warn("pnpm not found -> `corepack enable` or `npm i -g pnpm`");
            hard_missing.push("pnpm");
        }
    }
    match which("git") {
        Some(p) => {
            let v = run(&p, &["--version"])
                .map(|o| o.stdout.trim().to_string())
                .unwrap_or_default();
            ok(&format!("git    {v}  ({})", p.display()));
        }
        None => {
            warn("git not found -> https://git-scm.com  (needed for the SDK sources)");
            hard_missing.push("git");
        }
    }
    let arch = repo.get("build.arch", "x86");
    match vcvars(&arch) {
        Some(p) => ok(&format!("MSVC   {arch}  ({})", p.display())),
        None => {
            warn("Visual Studio Build Tools not found -> https://aka.ms/vs/17/release/vs_BuildTools.exe");
            warn("  install the \"Desktop development with C++\" workload");
            hard_missing.push("msvc");
        }
    }

    step("pinned dependencies");
    let hl = repo.hl2sdk();
    let mm = repo.metamod();
    let hl_ok = hl.join("public/engine").is_dir();
    let mm_ok = mm.join("core/sourcehook").is_dir();
    if hl_ok {
        ok(&format!("hl2sdk-l4d2  {}", hl.display()));
    } else {
        warn(&format!(
            "hl2sdk-l4d2 missing -> cargo run -p xtask -- deps  ({})",
            hl.display()
        ));
    }
    if mm_ok {
        ok(&format!("metamod      {}", mm.display()));
    } else {
        warn(&format!(
            "metamod missing -> cargo run -p xtask -- deps  ({})",
            mm.display()
        ));
    }
    let dist = repo.dist();
    let dll = dist.join("addons/Left4AntiCheat/bin/l4ac_mm.dll");
    if dll.is_file() {
        ok(&format!("last build   {}", dll.display()));
    } else {
        info("nothing built yet -> cargo run -p xtask -- build");
    }

    if hard_missing.is_empty() && hl_ok && mm_ok {
        step("ready: `cargo run -p xtask -- build`");
        Ok(())
    } else {
        let mut todo = Vec::new();
        if !hard_missing.is_empty() {
            todo.push(format!("install: {}", hard_missing.join(", ")));
        }
        if !hl_ok || !mm_ok {
            todo.push("`cargo run -p xtask -- deps`".to_string());
        }
        Err(Fail::Missing(todo.join(" + ")))
    }
}

// ---------------------------------------------------------------------------
// deps
// ---------------------------------------------------------------------------

fn cmd_deps(args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let git = which("git").ok_or_else(|| Fail::Missing("git (https://git-scm.com)".into()))?;
    let offline = args.iter().any(|a| a == "--offline");
    let mut fresh = false;

    let hl = repo.hl2sdk();
    fresh |= fetch_pinned(
        &git,
        &hl,
        HL2SDK_URL,
        "l4d2",
        &repo.get("sdk.hl2sdk_rev", "ee978cde412bb8720453f1f89e5748ec1449a4b3"),
        offline,
    )?;

    let mm = repo.metamod();
    fresh |= fetch_pinned(
        &git,
        &mm,
        METAMOD_URL,
        "master",
        &repo.get(
            "sdk.metamod_rev",
            "406383afe6bc1d85b0280337dffccaf720f9f4b1",
        ),
        offline,
    )?;

    // MetaMod has a submodule the compiler needs.
    let amtl = mm.join("third_party/amtl");
    if amtl.join("amtl/am-string.h").is_file() {
        ok("amitl submodule present");
    } else if offline {
        return Err(Fail::Missing(format!(
            "{} (submodule; run `deps` with a network connection)",
            amtl.display()
        )));
    } else {
        step("metamod submodules");
        run_live(
            &git,
            &[
                os("submodule"),
                os("update"),
                os("--init"),
                os("--depth"),
                os("1"),
            ],
            &mm,
        )?;
    }

    if fresh {
        info("SDK sources changed -- the next build recompiles the extension");
    }
    step("dependencies ready");
    info(&format!("hl2sdk-l4d2 -> {}", hl.display()));
    info(&format!("metamod      -> {}", mm.display()));
    Ok(())
}

/// Clone + checkout + verify a pinned revision. Returns true if anything moved.
fn fetch_pinned(
    git: &Path,
    dir: &Path,
    url: &str,
    branch: &str,
    rev: &str,
    offline: bool,
) -> R<bool> {
    let label = dir.file_name().unwrap().to_string_lossy().into_owned();
    step(&format!("{label} @ {}", &rev[..rev.len().min(10)]));
    if dir.join(".git").exists() || dir.join(".git").is_file() {
        let head = run(git, &["-C", &dir.to_string_lossy(), "rev-parse", "HEAD"])?;
        if head.code == 0 && head.stdout.trim() == rev {
            ok("already at the pinned revision");
            return Ok(false);
        }
        if offline {
            warn("pinned revision differs but --offline was given");
            return Ok(false);
        }
        let _ = run(
            git,
            &[
                "-C",
                &dir.to_string_lossy(),
                "fetch",
                "--depth",
                "1",
                url,
                rev,
            ],
        );
        let co = run(
            git,
            &["-C", &dir.to_string_lossy(), "checkout", "--detach", rev],
        );
        if co.as_ref().map(|o| o.code == 0).unwrap_or(false) {
            ok("moved to the pinned revision");
            return Ok(true);
        }
        return Err(Fail::Error(format!(
            "cannot checkout {rev} in {}: {}",
            dir.display(),
            co.map(|o| o.stderr).unwrap_or_default()
        )));
    }
    if offline {
        return Err(Fail::Missing(format!(
            "{} (run `deps` once with a network)",
            dir.display()
        )));
    }
    fs::create_dir_all(dir.parent().unwrap_or(Path::new(".")))
        .map_err(|e| Fail::Error(format!("mkdir: {e}")))?;
    info(&format!("cloning {url} (depth 1, branch {branch})"));
    let tmp = dir.with_extension("clone-tmp");
    let _ = fs::remove_dir_all(&tmp);
    run_live(
        git,
        &[
            os("clone"),
            os("--depth"),
            os("1"),
            os("--branch"),
            os(branch),
            os(url),
            tmp.as_os_str().to_owned(),
        ],
        &repo_cwd(),
    )?;
    // fetch the exact commit if the branch tip is not it
    let head = run(git, &["-C", &tmp.to_string_lossy(), "rev-parse", "HEAD"])?;
    if head.stdout.trim() != rev {
        info("branch tip != pinned revision, fetching it directly");
        let _ = run(
            git,
            &[
                "-C",
                &tmp.to_string_lossy(),
                "fetch",
                "--depth",
                "1",
                url,
                rev,
            ],
        );
        let co = run(
            git,
            &["-C", &tmp.to_string_lossy(), "checkout", "--detach", rev],
        )?;
        if co.code != 0 {
            let _ = fs::remove_dir_all(&tmp);
            return Err(Fail::Error(format!(
                "revision {rev} is not reachable in {url}. Check sdk.*_rev in build.toml.\n{}",
                co.stderr
            )));
        }
    }
    fs::rename(&tmp, dir).map_err(|e| Fail::Error(format!("rename: {e}")))?;
    ok(&format!("cloned into {}", dir.display()));
    Ok(true)
}

fn repo_cwd() -> PathBuf {
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

// ---------------------------------------------------------------------------
// build
// ---------------------------------------------------------------------------

struct BuildCtx {
    repo: Repo,
    web_only: bool,
    rust_only: bool,
    cpp_only: bool,
    force: bool,
    offline: bool,
}

fn cmd_build(args: &[String]) -> R<()> {
    let mut ctx = BuildCtx {
        repo: Repo::find()?,
        web_only: false,
        rust_only: false,
        cpp_only: false,
        force: args.iter().any(|a| a == "--force"),
        offline: args.iter().any(|a| a == "--offline"),
    };
    for a in args {
        match a.as_str() {
            "--web-only" => ctx.web_only = true,
            "--rust-only" => ctx.rust_only = true,
            "--cpp-only" => ctx.cpp_only = true,
            "--force" | "--offline" => {}
            other => return Err(Fail::Usage(format!("unknown build flag `{other}`"))),
        }
    }
    let started = Instant::now();

    if !ctx.offline {
        // Dependency resolution is only reached when something is actually missing,
        // so a normal rebuild never needs the network.
        ensure_deps(&ctx)?;
    }

    if !ctx.rust_only && !ctx.cpp_only {
        build_web(&ctx)?;
    }
    if !ctx.web_only && !ctx.cpp_only {
        build_rust(&ctx)?;
    }
    if !ctx.web_only && !ctx.rust_only {
        build_cpp(&ctx)?;
    }
    if !ctx.web_only && !ctx.rust_only && !ctx.cpp_only {
        assemble_dist(&ctx)?;
    }

    step(&format!(
        "done in {:.1}s -> {}",
        started.elapsed().as_secs_f32(),
        ctx.repo.dist().display()
    ));
    Ok(())
}

/// Build the self-contained desktop console (Tauri 2 + WebView2). The console
/// links the detection daemon (`l4ac` crate) in process, so this also compiles
/// the detector and embeds the freshly built WebUI; nothing but the single
/// `l4ac-console.exe` is needed at runtime.
fn cmd_app(args: &[String]) -> R<()> {
    let mut debug = false;
    let mut force = false;
    for a in args {
        match a.as_str() {
            "--debug" => debug = true,
            "--force" => force = true,
            other => return Err(Fail::Usage(format!("unknown app flag `{other}`"))),
        }
    }

    let ctx = BuildCtx {
        repo: Repo::find()?,
        web_only: false,
        rust_only: false,
        cpp_only: false,
        force,
        offline: false,
    };
    // `web/dist` is embedded into the binary at compile time.
    build_web(&ctx)?;

    let cargo = cargo_exe().ok_or_else(|| Fail::Missing("cargo (https://rustup.rs)".into()))?;
    step("desktop console (tauri / webview2, daemon in process)");
    let mut cargs = vec![os("build"), os("-p"), os("l4ac-app")];
    if !debug {
        cargs.push(os("--release"));
    }
    run_live(&cargo, &cargs, &ctx.repo.root)?;

    let profile = if debug { "debug" } else { "release" };
    let exe = ctx
        .repo
        .root
        .join(format!("target/{profile}/l4ac-app.exe"));
    if !exe.is_file() {
        return Err(Fail::Error(format!("{} was not produced", exe.display())));
    }
    let name = ctx.repo.get("package.name", "l4ac");
    let dest = ctx.repo.dist().join(&name).join("l4ac-console.exe");
    copy_file(&exe, &dest)?;
    ok(&format!("{}", dest.display()));
    info("double-click it: it runs the detection daemon in-process and opens the console");
    Ok(())
}

fn ensure_deps(ctx: &BuildCtx) -> R<()> {
    let hl_ok = ctx.repo.hl2sdk().join("public/engine").is_dir();
    let mm_ok = ctx.repo.metamod().join("core/sourcehook").is_dir();
    if hl_ok && mm_ok {
        return Ok(());
    }
    warn("SDK sources missing, resolving them now (this happens once)");
    cmd_deps(&[])
}

fn build_web(ctx: &BuildCtx) -> R<()> {
    let web = ctx.repo.root.join("web");
    let dist = web.join("dist");
    let src_newest = std::cmp::max(
        walk_mtime(&web.join("src")),
        std::cmp::max(
            walk_mtime(&web.join("diagram")),
            std::cmp::max(
                kind_of(&web.join("package.json")),
                kind_of(&web.join("vite.config.ts")),
            ),
        ),
    );
    if !ctx.force
        && dist.join("index.html").is_file()
        && kind_of(&dist.join("index.html")) >= src_newest
    {
        ok("web   up to date");
        return Ok(());
    }
    step("web (svelte + vite)");
    let node = which("node").ok_or_else(|| Fail::Missing("node (https://nodejs.org)".into()))?;
    // Everything below runs the toolchain directly through this interpreter
    // instead of `pnpm run`, so it behaves the same on pnpm 9, 10 and 12:
    // newer pnpm re-runs an install before every script and refuses to finish
    // while esbuild's postinstall is unvetted, and its shell can lose the
    // node directory. `vite build` is just a JS entry point -- call it.
    let node_env = with_node_on_path(&node);
    if !modules_look_usable(&web) {
        info("installing frontend dependencies (first run, a few minutes)");
        install_web_deps(&node, &node_env, &web)?;
        if !modules_look_usable(&web) {
            return Err(Fail::Error(
                "pnpm finished but web/node_modules has no vite/svelte/esbuild; run `pnpm install` in web/ by hand".into(),
            ));
        }
    }
    let vite = web.join("node_modules/vite/bin/vite.js");
    if vite.is_file() {
        run_live_with_env(&node, &[node_script(&vite), os("build")], &web, &node_env)?;
    } else {
        warn("vite entry point missing, falling back to `pnpm run build`");
        run_pnpm(&node, &web, &["run", "build"])?;
    }
    if !dist.join("index.html").is_file() {
        return Err(Fail::Error(
            "vite finished but web/dist/index.html is missing".into(),
        ));
    }
    ok("web/dist refreshed");
    Ok(())
}

/// `node <script> <args>` -- one argument list for the interpreter.
fn node_script(script: &Path) -> OsString {
    script.as_os_str().to_owned()
}

/// `PATH` with node's own directory in front, so npm scripts that shell out to
/// bare `node` (vite's bin shims, corepack) still resolve on a machine whose
/// PATH lost `C:\Program Files\nodejs`.
fn with_node_on_path(node: &Path) -> Vec<(OsString, OsString)> {
    let dir = node.parent().unwrap_or(Path::new("."));
    let mut path = dir.to_path_buf();
    if let Some(existing) = env::var_os("PATH") {
        path.push(";");
        path.push(existing);
    }
    vec![(os("PATH"), path.into_os_string())]
}

/// Installs the frontend dependencies.
///
/// `--ignore-scripts` is deliberate: what the build needs from esbuild is the
/// platform binary that ships inside `@esbuild/win32-x64`, not esbuild's
/// postinstall (which fails anyway when the package is linked in from pnpm's
/// store). Without it pnpm >= 10 finishes with ERR_PNPM_IGNORED_BUILDS.
fn install_web_deps(node: &Path, node_env: &[(OsString, OsString)], web: &Path) -> R<()> {
    let attempts: [&[&str]; 3] = [
        &[
            "install",
            "--frozen-lockfile",
            "--config.ignore-scripts=true",
        ],
        &["install", "--config.ignore-scripts=true"],
        &["install", "--frozen-lockfile"],
    ];
    let mut last: Option<Fail> = None;
    for (i, args) in attempts.iter().enumerate() {
        if i == 1 {
            warn("frozen lockfile failed, retrying with a normal install");
        }
        match run_pnpm_env(node, web, args, node_env) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if modules_look_usable(web) {
                    warn("dependency install reported a problem but node_modules is populated; continuing");
                    return Ok(());
                }
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| Fail::Error("pnpm install failed".into())))
}

/// Cheap sanity check that `pnpm` actually put the toolchain on disk.
fn modules_look_usable(web: &Path) -> bool {
    for rel in [
        "node_modules/vite/bin/vite.js",
        "node_modules/svelte/package.json",
        "node_modules/esbuild/package.json",
    ] {
        if !web.join(rel).is_file() {
            return false;
        }
    }
    true
}

fn run_pnpm(node: &Path, cwd: &Path, args: &[&str]) -> R<()> {
    run_pnpm_env(node, cwd, args, &[])
}

fn run_pnpm_env(node: &Path, cwd: &Path, args: &[&str], envs: &[(OsString, OsString)]) -> R<()> {
    let _ = node;
    // Prefer the pnpm shim; corepack is the fallback for people who never
    // installed pnpm globally.
    if let Some(pnpm) = which("pnpm") {
        let mut v: Vec<OsString> = args.iter().map(|s| os(*s)).collect();
        let mut prog = pnpm.clone();
        let mut prefix: Vec<OsString> = Vec::new();
        if pnpm.extension().map(|e| e == "cmd").unwrap_or(false) {
            // .cmd shims must go through cmd.exe when spawned directly
            prefix.push(os("/c"));
            v.insert(0, pnpm.as_os_str().to_owned());
            prog = PathBuf::from("cmd.exe");
        }
        prefix.extend(v);
        return run_live_with_env(&prog, &prefix, cwd, envs);
    }
    if let Some(corepack) = which("corepack") {
        let mut v: Vec<OsString> = vec![os("pnpm")];
        v.extend(args.iter().map(|s| os(*s)));
        if corepack.extension().map(|e| e == "cmd").unwrap_or(false) {
            let mut w: Vec<OsString> = vec![os("/c"), corepack.as_os_str().to_owned()];
            w.extend(v);
            return run_live_with_env("cmd.exe", &w, cwd, envs);
        }
        return run_live_with_env(&corepack, &v, cwd, envs);
    }
    Err(Fail::Missing("pnpm".into()))
}

fn build_rust(ctx: &BuildCtx) -> R<()> {
    step("rust (l4ac)");
    let cargo = cargo_exe().ok_or_else(|| Fail::Missing("cargo (https://rustup.rs)".into()))?;
    let exe = ctx.repo.root.join("target/release/l4ac.exe");
    run_live(
        &cargo,
        &[os("build"), os("--release"), os("-p"), os("l4ac")],
        &ctx.repo.root,
    )?;
    if !exe.is_file() {
        return Err(Fail::Error(format!("{} was not produced", exe.display())));
    }
    // Assert the UI really got embedded -- a silent empty build is the classic
    // way to ship an exe whose WebUI answers 404.
    let size = fs::metadata(&exe).map(|m| m.len()).unwrap_or(0);
    let ui = ctx.repo.root.join("web/dist/index.html");
    let ui_len = fs::metadata(&ui).map(|m| m.len()).unwrap_or(0);
    if ui_len > 0 && size < 1_000_000 {
        warn(&format!(
            "{} is only {} bytes; the embedded UI may be missing",
            exe.file_name().unwrap().to_string_lossy(),
            size
        ));
    }
    ok(&format!(
        "{} ({:.1} MiB)",
        exe.display(),
        size as f64 / 1048576.0
    ));
    Ok(())
}

fn msvc_include_dirs(repo: &Repo) -> Vec<PathBuf> {
    let hl = repo.hl2sdk();
    let mm = repo.metamod();
    vec![
        mm.join("public"),
        mm.join("core"),
        mm.join("core/sourcehook"),
        hl.join("public"),
        hl.join("public/engine"),
        hl.join("public/mathlib"),
        hl.join("public/vstdlib"),
        hl.join("public/tier0"),
        hl.join("public/tier1"),
        hl.join("public/game/server"),
        hl.join("game/shared"),
        hl.join("common"),
        hl.join("public/toolframework"),
    ]
}

/// Recursively collect every .cpp/.h under `root`, sorted so the compile list
/// and compile_commands.json are stable between runs.
fn collect_cpp_tree(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return,
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else if matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("cpp") | Some("h")
            ) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

fn build_cpp(ctx: &BuildCtx) -> R<()> {
    let src_root = ctx.repo.root.join("ext/l4ac_mm/src");
    let entry = src_root.join("l4ac_mm.cpp");
    if !entry.is_file() {
        return Err(Fail::Error(format!("{} is missing", entry.display())));
    }
    let tree = collect_cpp_tree(&src_root);
    let sources: Vec<PathBuf> = tree
        .iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("cpp"))
        .cloned()
        .collect();
    let out_dir = ctx.repo.dist().join("addons/Left4AntiCheat/bin");
    let dll = out_dir.join("l4ac_mm.dll");
    let includes = msvc_include_dirs(&ctx.repo);
    let mut inputs: Vec<PathBuf> = includes.iter().map(|d| d.to_path_buf()).collect();
    inputs.extend(tree.iter().cloned());
    if !ctx.force && !is_stale(&dll, &inputs) {
        ok("cpp   up to date");
        return Ok(());
    }
    step("cpp (MetaMod extension)");
    let arch = ctx.repo.get("build.arch", "x86");
    let vcv = vcvars(&arch)
        .ok_or_else(|| Fail::Missing("Visual Studio Build Tools + C++ workload".into()))?;
    fs::create_dir_all(&out_dir).map_err(|e| Fail::Error(format!("mkdir: {e}")))?;
    let objdir = ctx.repo.root.join("target/xtask-obj");
    fs::create_dir_all(&objdir).map_err(|e| Fail::Error(format!("mkdir: {e}")))?;

    let mut cl_args: Vec<String> = vec![
        "/nologo".into(),
        "/LD".into(),
        "/std:c++17".into(),
        "/EHsc".into(),
        "/O2".into(),
        "/MT".into(),
        "/DLEFT4DEAD2".into(),
        "/DWIN32".into(),
        "/D_WINDOWS".into(),
    ];
    for d in &includes {
        cl_args.push(format!("/I\"{}\"", d.display()));
    }
    // Project headers are included src-root-relative ("core/...", "server/..."),
    // so the source tree itself has to be an include directory.
    cl_args.push(format!("/I\"{}\"", src_root.display()));
    let extra_inc = ctx.repo.get("build.extra_includes", "");
    for d in extra_inc
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        cl_args.push(format!("/I\"{d}\""));
    }
    for src in &sources {
        cl_args.push(format!("\"{}\"", src.display()));
    }
    cl_args.push(format!("/Fe:\"{}\"", dll.display()));
    // Keep the PDB under target/ (never in dist/): a crash dump is only worth
    // reading when the symbols that produced the DLL are still around.
    cl_args.push(format!(
        "/Fd:\"{}\"",
        objdir.join("l4ac_mm.pdb").display()
    ));
    // .obj files must not land in the release folder
    cl_args.push(format!(
        "/Fo:\"{}\\\\\"",
        ctx.repo.root.join("target/xtask-obj").display()
    ));
    cl_args.push("/link".into());
    // The hl2sdk ships prebuilt 32-bit import libs here; without /LIBPATH the
    // link fails with LNK1181: cannot open input file 'tier1.lib'.
    let libdir = ctx.repo.hl2sdk().join("lib/public");
    cl_args.push(format!("/LIBPATH:{}", libdir.display()));
    let mut libs: Vec<String> = vec![
        "tier1".into(),
        "mathlib".into(),
        "tier0".into(),
        "vstdlib".into(),
    ];
    let extra_libs = ctx.repo.get("build.extra_libs", "");
    libs.extend(
        extra_libs
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    );
    for l in &libs {
        cl_args.push(format!("{l}.lib"));
    }

    let script = format!(
        "@echo off\r\ncall \"{}\" >nul 2>&1\r\nif errorlevel 1 (echo vcvars failed & exit /b 1)\r\ncl {}\r\n",
        vcv.display(),
        cl_args.join(" ")
    );
    let bat = ctx.repo.root.join("target/xtask-build-cpp.cmd");
    fs::create_dir_all(bat.parent().unwrap()).map_err(|e| Fail::Error(format!("mkdir: {e}")))?;
    fs::write(&bat, script).map_err(|e| Fail::Error(format!("write {}: {e}", bat.display())))?;
    run_live("cmd.exe", &[os("/c"), bat.as_os_str().to_owned()], &out_dir)?;
    if !dll.is_file() {
        return Err(Fail::Error(format!(
            "cl failed, {} not produced",
            dll.display()
        )));
    }
    // The libs live next to the SDK, and .obj files land in the cwd.
    for junk in fs::read_dir(&out_dir).into_iter().flatten().flatten() {
        let p = junk.path();
        if p.extension().map(|e| e == "obj").unwrap_or(false) {
            let _ = fs::remove_file(p);
        }
    }
    // The .exp/.import/.lib droppings of `cl /LD` are build-time only; on a
    // 32-bit DLL the import lib is what makes Node's native-module loader (:8090)
    // emit "cannot be used on this platform". Delete them before packaging.
    for name in ["l4ac_mm.exp", "l4ac_mm.lib", "l4ac_mm.ilk", "l4ac_mm.pdb"] {
        let _ = fs::remove_file(out_dir.join(name));
    }
    let size = fs::metadata(&dll).map(|m| m.len()).unwrap_or(0);
    ok(&format!(
        "{} ({:.0} KiB)",
        dll.display(),
        size as f64 / 1024.0
    ));
    info(&format!(
        "pdb   {} (symbols for crash dumps; run `xtask ide` for the cdb line)",
        objdir.join("l4ac_mm.pdb").display()
    ));
    Ok(())
}

fn copy_file(from: &Path, to: &Path) -> R<()> {
    if let Some(p) = to.parent() {
        fs::create_dir_all(p).map_err(|e| Fail::Error(format!("mkdir {}: {e}", p.display())))?;
    }
    fs::copy(from, to)
        .map_err(|e| Fail::Error(format!("copy {} -> {}: {e}", from.display(), to.display())))?;
    Ok(())
}

fn assemble_dist(ctx: &BuildCtx) -> R<()> {
    step("assemble dist/");
    let d = ctx.repo.dist();
    let stage = d.join("stage");
    // A full build replaces the release tree, but that tree is also where
    // operators run from: recordings are opt-in (console 会话 → 开始录制) and
    // the console keeps l4ac-console.log beside the exe. Those files are run
    // output, not release content: stash them and put them back after staging.
    let release = d.join("l4ac");
    let keep: Vec<PathBuf> = fs::read_dir(&release)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
        .into_iter()
        .filter(|p| {
            p.is_file()
                && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    let n = n.to_ascii_lowercase();
                    n.ends_with(".jsonl") || n.ends_with(".log")
                })
        })
        .collect();
    let stash = d.join("stage-keep");
    let _ = fs::remove_dir_all(&stash);
    let old_config = fs::read_to_string(release.join("configs.toml")).ok();
    if !keep.is_empty() {
        fs::create_dir_all(&stash).map_err(|e| Fail::Error(format!("mkdir keep: {e}")))?;
        for path in &keep {
            copy_file(path, &stash.join(path.file_name().unwrap_or_default()))?;
        }
        info(&format!(
            "preserving {} run file(s) from the old tree",
            keep.len()
        ));
    }
    // Rebuild the release tree from scratch so a stale file never ships. The
    // previous `l4ac/` tree is *not* deleted here: it is swapped out after the
    // new tree is fully staged, so a failed rename can never leave dist/ without
    // a usable release (that failure path once wiped a recording kept next to
    // the exe).
    for sub in ["stage", "docs"] {
        let _ = fs::remove_dir_all(d.join(sub));
    }
    fs::create_dir_all(&stage).map_err(|e| Fail::Error(format!("mkdir: {e}")))?;

    // ---- the server-side drop-in (what 90% of people want) ----
    copy_file(
        &d.join("addons/Left4AntiCheat/bin/l4ac_mm.dll"),
        &stage.join("addons/Left4AntiCheat/bin/l4ac_mm.dll"),
    )?;
    let vdf = ctx
        .repo
        .root
        .join("ext/l4ac_mm/dist/addons/metamod/l4ac.vdf");
    write_vdf(&vdf)?;
    copy_file(&vdf, &stage.join("addons/metamod/l4ac.vdf"))?;
    fs::write(
        stage.join("addons/Left4AntiCheat/bans.txt"),
        "# L4AC server blacklist -- one SteamID per line: id|reason\r\n",
    )
    .map_err(|e| Fail::Error(format!("write bans.txt: {e}")))?;

    // ---- the detector: exe + config written for this exact layout ----
    // Never use a leading '/' for a destination: on Windows `Path::join` treats
    // a rooted-but-prefixless path as absolute and drops `stage`, so the file
    // silently lands in C:\ instead of the release tree.
    copy_file(
        &ctx.repo.root.join("target/release/l4ac.exe"),
        &stage.join("l4ac.exe"),
    )?;
    // The console is the product: it links the daemon in process, so it needs
    // no l4ac.exe beside it. `l4ac.exe` still ships for headless servers and
    // for the replay/analyze/send-cmd CLI.
    let console = ctx.repo.root.join("target/release/l4ac-app.exe");
    if console.is_file() {
        copy_file(&console, &stage.join("l4ac-console.exe"))?;
        info("desktop console included (l4ac-console.exe, self-contained)");
    }
    let toml = render_release_config();
    fs::write(stage.join("configs.toml"), toml)
        .map_err(|e| Fail::Error(format!("write configs.toml: {e}")))?;

    // ---- operator scripts + notes ----
    for (from, to) in [
        ("tools/scripts/README.md", "README.md"),
    ] {
        let src = ctx.repo.root.join(from);
        if src.is_file() {
            copy_file(&src, &stage.join(to))?;
        }
    }
    for inc in ctx
        .repo
        .get(
            "package.include",
            "README.md,LICENSE,docs/learning-path.md,docs/build-tool.md",
        )
        .split(',')
    {
        let inc = inc.trim();
        if inc.is_empty() {
            continue;
        }
        let src = ctx.repo.root.join(inc);
        if src.is_file() {
            // keep the sub-folder (docs/x.md) so links between docs still work
            let rel = src
                .strip_prefix(&ctx.repo.root)
                .unwrap_or(&src)
                .to_path_buf();
            copy_file(&src, &stage.join(rel))?;
        }
    }

    // stage -> dist/<name>. Swap the previous tree aside and delete it only once
    // the new tree is in place; on failure roll the old tree back.
    let name = ctx.repo.get("package.name", "l4ac");
    let final_dir = d.join(&name);
    let previous = d.join(format!("{name}.old"));
    let _ = fs::remove_dir_all(&previous);
    let had_previous = final_dir.exists();
    if had_previous {
        // A detector or server still running from dist/l4ac holds the folder open
        // and Windows refuses the move; say what to close instead of a bare OS error.
        fs::rename(&final_dir, &previous).map_err(|e| {
            Fail::Error(format!(
                "cannot move the old dist/{name} aside ({e}) -- close l4ac.exe / srcds.exe still running from 
                 it and rebuild, or delete the folder by hand"
            ))
        })?;
    }
    if let Err(e) = fs::rename(&stage, &final_dir) {
        if had_previous {
            let _ = fs::rename(&previous, &final_dir);
        }
        return Err(Fail::Error(format!("rename: {e}")));
    }
    if had_previous {
        let _ = fs::remove_dir_all(&previous);
    }
    if !keep.is_empty() {
        for path in &keep {
            let name = path.file_name().unwrap_or_default();
            copy_file(&stash.join(name), &final_dir.join(name))?;
        }
        let _ = fs::remove_dir_all(&stash);
        info("run files restored next to the exe");
    }
    // The operator's config is the authority, not the template: keeping it in
    // place means a re-build never resets weights or the kick threshold, and the
    // template is written beside it for anyone who wants the new defaults.
    if let Some(old) = old_config {
        let dest = final_dir.join("configs.toml");
        let fresh = fs::read_to_string(&dest).unwrap_or_default();
        if old != fresh {
            let template = final_dir.join("configs.toml.template");
            fs::write(&template, &fresh)
                .map_err(|e| Fail::Error(format!("write {}: {e}", template.display())))?;
            fs::write(&dest, &old)
                .map_err(|e| Fail::Error(format!("write {}: {e}", dest.display())))?;
            let _ = fs::remove_file(final_dir.join("configs.toml.kept"));
            warn("configs.toml differs from the new template -- kept yours (template: configs.toml.template)");
        }
    }
    ok(&format!("{}", final_dir.display()));
    info("addons/  -> drop into <game>/left4dead2/");
    info("/ -> run l4ac-console.exe");
    Ok(())
}

/// The VDF is what MetaMod actually reads to find the extension, so it is
/// generated rather than checked in: a build from a tree where ext/l4ac_mm/dist
/// was cleaned must still produce one.
fn write_vdf(path: &Path) -> R<()> {
    const VDF: &str =
        "\"Plugin\"\r\n{\r\n\t\"file\"\t\"addons/Left4AntiCheat/bin/l4ac_mm\"\r\n}\r\n";
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).map_err(|e| Fail::Error(format!("mkdir {}: {e}", p.display())))?;
    }
    fs::write(path, VDF).map_err(|e| Fail::Error(format!("write {}: {e}", path.display())))
}

/// The config shipped inside the release package. Kept as a real file so it
/// can be read as a config rather than as Rust string escapes.
const RELEASE_CONFIG: &str = include_str!("../release/configs.toml");

fn render_release_config() -> String {
    RELEASE_CONFIG.to_string()
}

// ---------------------------------------------------------------------------
// test
// ---------------------------------------------------------------------------

fn cmd_test(args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let cargo = cargo_exe().ok_or_else(|| Fail::Missing("cargo".into()))?;
    step("cargo test");
    run_live(
        &cargo,
        &[os("test"), os("--release"), os("-p"), os("l4ac")],
        &repo.root,
    )?;

    // Refresh each recording's `manifest.txt`: `l4ac --analyze` feeds the
    // recording through the current detector and records the resulting alert
    // list, so a manifest always reflects exactly what this build detects.
    let cases = repo.root.join("tests/replay");
    let exe = repo.root.join("target/release/l4ac.exe");
    if cases.is_dir() {
        if !exe.is_file() {
            warn("detector not built; run `cargo run -p xtask -- build` first");
        } else if !has_recordings(&cases) {
            warn("no replay recordings under tests/replay; skipping");
        } else {
            step("replay analysis -> manifest.txt");
            let mut recordings = Vec::new();
            collect_recordings(&cases, &mut recordings);
            for rec in &recordings {
                let rec_str = rec.to_string_lossy();
                let out = run(&exe, &["--analyze", rec_str.as_ref()])?;
                print!("{}", out.stdout);
                if !out.stderr.is_empty() {
                    eprint!("{}", out.stderr);
                }
                if out.code != 0 {
                    return Err(Fail::Error(format!("replay analysis exited {}", out.code)));
                }
            }
            ok("replay manifests refreshed");
        }
    }

    // Recorded sessions are the project's regression corpus: a rule change that
    // fires on a clean recording is a false positive, and that is a bug.
    let session = args
        .iter()
        .position(|a| a == "--session")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let session = session.or_else(|| {
        let d = repo.dist().join("session.jsonl");
        d.is_file().then_some(d)
    });
    match session {
        Some(p) if p.is_file() => {
            step(&format!("replay {}", p.display()));
            if !exe.is_file() {
                warn("detector not built; run `cargo run -p xtask -- build` first");
                return Ok(());
            }
            let out = run(&exe, &["--replay", &p.to_string_lossy(), "--no-record"])?;
            print!("{}", out.stdout);
            if !out.stderr.is_empty() {
                eprint!("{}", out.stderr);
            }
            if out.code != 0 {
                return Err(Fail::Error(format!("replay exited {}", out.code)));
            }
            // Replay prints one `[N] ALERT @<ms> rule=...` line per alert.
            let alerts = out.stdout.lines().filter(|l| l.contains("ALERT @")).count();
            if alerts > 0 {
                warn(&format!(
                    "{alerts} alert(s) on a recorded session -- check for false positives"
                ));
            } else {
                ok("no alerts on the recording");
            }
        }
        _ => info("no recording to replay (pass --session FILE to check one)"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// package
// ---------------------------------------------------------------------------

fn cmd_package(args: &[String]) -> R<()> {
    cmd_build(args)?;
    let repo = Repo::find()?;
    step("package");
    // version comes from the detector crate so one number names a release
    let version =
        crate_version(&repo.root.join("rust/l4ac/Cargo.toml")).unwrap_or_else(|| "0.0.0".into());
    let name = repo.get("package.name", "l4ac");
    let src = repo.dist().join(&name);
    let zip = repo.dist().join(format!("{name}-{version}.zip"));
    let _ = fs::remove_file(&zip);
    let ps = format!(
        "Compress-Archive -Path '{}\\*' -DestinationPath '{}' -Force",
        src.display(),
        zip.display()
    );
    run_live(
        "powershell.exe",
        &[os("-NoProfile"), os("-Command"), os(ps)],
        &repo.root,
    )?;
    let size = fs::metadata(&zip).map(|m| m.len()).unwrap_or(0);
    ok(&format!(
        "{} ({:.1} MiB)",
        zip.display(),
        size as f64 / 1048576.0
    ));
    Ok(())
}

fn crate_version(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let mut in_pkg = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_pkg = t == "[package]";
            continue;
        }
        if in_pkg {
            if let Some(v) = t.strip_prefix("version") {
                let v = v.trim().trim_start_matches('=').trim();
                return Some(v.trim_matches('"').to_string());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// install / clean
// ---------------------------------------------------------------------------

fn cmd_install(args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let mut target: Option<PathBuf> = None;
    let mut kill = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--server" => {
                target = args.get(i + 1).map(PathBuf::from);
                i += 1;
            }
            "--kill" => kill = true,
            other => return Err(Fail::Usage(format!("unknown install flag `{other}`"))),
        }
        i += 1;
    }
    let Some(server) = target else {
        return Err(Fail::Usage(
            "install needs the game folder: --server \"D:\\Left 4 Dead 2\"".into(),
        ));
    };
    let addons = server.join("left4dead2/addons");
    if !addons.is_dir() {
        return Err(Fail::Error(format!(
            "{} does not look like a L4D2 install (no left4dead2/addons)",
            server.display()
        )));
    }
    let src = repo.dist().join(repo.get("package.name", "l4ac"));
    if !src.join("addons/Left4AntiCheat/bin/l4ac_mm.dll").is_file() {
        return Err(Fail::Error(
            "nothing built yet; run `cargo run -p xtask -- build`".into(),
        ));
    }
    if kill {
        let _ = run("taskkill.exe", &["/IM", "srcds.exe", "/F"]);
        let _ = run("taskkill.exe", &["/IM", "l4ac.exe", "/F"]);
        std::thread::sleep(std::time::Duration::from_millis(1500));
    }
    step(&format!("install -> {}", addons.display()));
    copy_file(
        &src.join("addons/Left4AntiCheat/bin/l4ac_mm.dll"),
        &addons.join("l4ac/bin/l4ac_mm.dll"),
    )?;
    copy_file(
        &src.join("addons/metamod/l4ac.vdf"),
        &addons.join("metamod/l4ac.vdf"),
    )?;
    let bans = addons.join("l4ac/bans.txt");
    if !bans.is_file() {
        fs::write(
            &bans,
            "# L4AC server blacklist -- one SteamID per line: id|reason\r\n",
        )
        .map_err(|e| Fail::Error(format!("write bans.txt: {e}")))?;
    }
    // The detector reads/writes the extension's blacklist, so point it at it --
    // but only on the first install: an operator who tuned weights in
    // addons/l4ac/configs.toml must not lose them to a re-install.
    let installed_config = addons.join("l4ac/configs.toml");
    if installed_config.is_file() {
        info("keeping the installed addons/l4ac/configs.toml (delete it to regenerate)");
    } else {
        let toml = render_release_config().replace(
            "bans_file = \"\"",
            &format!("bans_file = \"{}\"", bans.display()),
        );
        fs::write(&installed_config, toml)
            .map_err(|e| Fail::Error(format!("write /configs.toml: {e}")))?;
    }
    copy_file(&src.join("l4ac.exe"), &addons.join("l4ac/l4ac.exe"))?;
    ok("extension + detector installed");
    info(&format!(
        "start the detector with: {}",
        addons.join("l4ac/l4ac.exe").display()
    ));
    info("then open http://127.0.0.1:8090/");
    Ok(())
}

/// Writes `compile_commands.json` for the C++ editor.
///
/// Without it the C/C++ extension has to guess, and it cannot: the headers this
/// extension includes live under `sdks/hl2sdk-l4d2` and `sdks/metamod`, which
/// no editor discovers on its own. The include list here is the same one
/// `build_cpp` hands to cl.exe, so what the editor sees is what the compiler
/// gets.
fn cmd_ide() -> R<()> {
    step("ide (compile_commands.json)");
    let repo = Repo::find()?;
    let src_root = repo.root.join("ext/l4ac_mm/src");
    let entry = src_root.join("l4ac_mm.cpp");
    if !entry.is_file() {
        return Err(Fail::Error(format!("{} is missing", entry.display())));
    }
    let sources: Vec<PathBuf> = collect_cpp_tree(&src_root)
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("cpp"))
        .collect();
    if sources.is_empty() {
        return Err(Fail::Error(format!(
            "{} contains no .cpp files",
            src_root.display()
        )));
    }
    let includes = msvc_include_dirs(&repo);
    // Mirrors build_cpp's cl.exe flags, minus the ones that only matter to the
    // linker and /O2 (the editor wants the same view as the compiler, not the
    // same optimisation).
    let mut flags = vec![
        "/c".to_string(),
        "/std:c++17".to_string(),
        "/EHsc".to_string(),
        "/DLEFT4DEAD2".to_string(),
        "/DWIN32".to_string(),
        "/D_WINDOWS".to_string(),
    ];
    for d in &includes {
        if d.is_dir() {
            flags.push(format!("/I{}", d.display()));
        }
    }
    // Every translation unit includes project headers src-root-relative.
    flags.push(format!("/I{}", src_root.display()));
    let entries: Vec<String> = sources
        .iter()
        .map(|cpp| serde_free_cc_entry(cpp, &flags))
        .collect();
    let path = repo.root.join("compile_commands.json");
    fs::write(&path, format!("[{}]\n", entries.join(",")))
        .map_err(|e| Fail::Error(format!("write {}: {e}", path.display())))?;
    // clangd reads compile_commands.json, but it is MSVC's view; the flags file
    // is the plain-clang fallback other editors use when nothing else is found.
    let mut clang: Vec<String> = vec![
        "--target=i686-pc-windows-msvc".into(),
        "-xc++".into(),
        "-std=c++17".into(),
        "-fms-compatibility".into(),
        "-fms-extensions".into(),
        "-DLEFT4DEAD2".into(),
        "-DWIN32".into(),
        "-D_WINDOWS".into(),
    ];
    for d in &includes {
        if d.is_dir() {
            clang.push(format!("-I{}", d.display()));
        }
    }
    clang.push(format!("-I{}", src_root.display()));
    let clang_path = repo.root.join("compile_flags.txt");
    fs::write(&clang_path, format!("{}\n", clang.join("\n")))
        .map_err(|e| Fail::Error(format!("write {}: {e}", clang_path.display())))?;
    ok(&format!(
        "{} + {} ({} include dirs)",
        path.display(),
        clang_path.file_name().unwrap().to_string_lossy(),
        includes.len()
    ));
    info("点一下右下角的 C++ 扩展 → \"Select IntelliSense Configuration\" 选它即可");
    // A dump is only readable with the DLL's PDB and the public symbol server.
    let symbols = repo.root.join("target/xtask-obj");
    info("crash dump: cdb -z <dump> -y \"srv*<public>\" -c \"!analyze -v; q\"");
    info(&format!(
        "  symbols: target/xtask-obj (l4ac_mm.pdb); add srv*{}*https://msdl.microsoft.com/download/symbols",
        symbols.display()
    ));
    Ok(())
}

/// Minimal JSON for one compile_commands entry -- no serde in this crate.
fn serde_free_cc_entry(file: &Path, args: &[String]) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let quoted: Vec<String> = args.iter().map(|a| format!("\"{}\"", esc(a))).collect();
    format!(
        "{{\"directory\": \"{}\", \"file\": \"{}\", \"arguments\": [\"cl.exe\", {}]}}",
        esc(&file
            .parent()
            .unwrap_or(Path::new("."))
            .display()
            .to_string()),
        esc(&file.display().to_string()),
        quoted.join(", ")
    )
}

fn cmd_clean() -> R<()> {
    let repo = Repo::find()?;
    step("clean (build output only -- SDKs and node_modules are kept)");
    for p in [
        repo.dist(),
        repo.root.join("target"),
        repo.root.join("web/dist"),
    ] {
        if p.exists() {
            fs::remove_dir_all(&p).map_err(|e| Fail::Error(format!("rm {}: {e}", p.display())))?;
            info(&format!("removed {}", p.display()));
        }
    }
    ok("clean");
    Ok(())
}

// ---------------------------------------------------------------------------

fn print_help() {
    println!(
        r#"
L4AC build tool  (run from anywhere inside the repo)

  cargo run -p xtask -- doctor     check toolchains + pinned dependencies
  cargo run -p xtask -- deps       clone/lock hl2sdk + metamod into sdks/
  cargo run -p xtask -- build      web -> rust -> cpp -> dist/
  cargo run -p xtask -- dist       same as build
  cargo run -p xtask -- app        self-contained console -> dist/l4ac/l4ac-console.exe
  cargo run -p xtask -- package    build + dist/l4ac-<version>.zip
  cargo run -p xtask -- test       cargo test + replay regression cases
  cargo run -p xtask -- verify     check tests/replay/cases cases + index
  cargo run -p xtask -- fixture cut --from FILE --slot N --label cheat|legit
  cargo run -p xtask -- fixture index
  cargo run -p xtask -- dev build | deploy | start | run | stop | health
  cargo run -p xtask -- dev feed [--shm NAME] [--capture FILE | --scenario NAME]
                            [--fast] [--loop] [--print] [--wait] [--speed N]
  cargo run -p xtask -- dev log [--file FILE] [--lines N]
  cargo run -p xtask -- dev rcon CMD [--password P] [--port N]
  cargo run -p xtask -- install    copy the release onto a server
  cargo run -p xtask -- ide        compile_commands.json for the C++ editor
  cargo run -p xtask -- clean      remove build output (keeps SDKs)

flags
  build --web-only | --rust-only | --cpp-only   build one part only
  build --force                                 ignore up-to-date checks
  build --offline                               never touch the network
  app --debug                                   unoptimised console build
  test  --session FILE                          also replay this recording
  fixture cut --from FILE --slot N --label cheat|legit [--name NAME] [--out DIR]
              [--from-t MS] [--to-t MS] [--pad MS]
              --expect "RULE OP N" (repeatable, or "total OP N")
  verify --cases DIR                            elsewhere than tests/replay
  dev start --server-only | --detector-only     bring up one half
  dev health --url URL                          probe another detector port
  dev log --file FILE                           tail another log
  dev rcon CMD --password P --port N
  install --server "D:\Left 4 Dead 2" [--kill]  target game folder

settings: build.toml  ([server] dir/port/rcon_password, [dev] shm_name)

exit codes
  0 ok   1 failed   2 a tool or dependency is missing (the message says which)
"#
    );
}

#[allow(dead_code)]
fn _unused(_p: &Path) -> bool {
    let _ = newer_exists(Path::new("."), Path::new("."));
    cfg!(windows)
}
