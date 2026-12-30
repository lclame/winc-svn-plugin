//! Operations shared by Winc commands and the sidebar.
mod changes;
mod commands;
mod editor;
pub(crate) mod log;
mod panel;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

pub use changes::{Row, STAGED, tracked};
pub use commands::dispatch;
pub use log::{Entry, FileDiff};
pub use panel::Backend;

use anyhow::{Context, Result, bail, ensure};
use percent_encoding::percent_decode_str;
use roxmltree::Node;
use std::collections::HashMap;
use std::env;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

fn system_chinese() -> bool {
    let language = env::var("SVN_PLUGIN_LANGUAGE").unwrap_or_else(|_| "auto".into());
    let locale = if language == "auto" {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|name| env::var(name).ok())
            .find(|s| !s.is_empty())
            .or_else(sys_locale::get_locale)
            .unwrap_or_default()
    } else {
        language
    };
    let locale = locale.to_ascii_lowercase();
    locale.starts_with("zh") || locale.starts_with("chinese")
}

static CHINESE: std::sync::LazyLock<std::sync::atomic::AtomicBool> =
    LazyLock::new(|| std::sync::atomic::AtomicBool::new(system_chinese()));

pub fn set_language(language: &str) {
    CHINESE.store(
        match language {
            "zh-CN" => true,
            "en-US" => false,
            _ => system_chinese(),
        },
        std::sync::atomic::Ordering::Relaxed,
    );
}

pub fn t(key: &'static str) -> &'static str {
    static EN: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../plugins/winc-svn-plugin/locales/en-US.json"
        ))
        .unwrap()
    });
    static ZH: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../plugins/winc-svn-plugin/locales/zh-CN.json"
        ))
        .unwrap()
    });
    if CHINESE.load(std::sync::atomic::Ordering::Relaxed) {
        &ZH[key]
    } else {
        &EN[key]
    }
}

// A desktop can pass a locale that isn't installed on a minimal Linux system.
// In that case SVN falls back to ASCII and cannot even open a Unicode WC.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
static MISSING_LOCALE: LazyLock<bool> = LazyLock::new(|| {
    // SAFETY: the empty C string requests the environment's locale. The new
    // locale is private, never activated, and freed here on success.
    unsafe {
        let locale = libc::newlocale(libc::LC_ALL_MASK, c"".as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return true;
        }
        libc::freelocale(locale);
        false
    }
});

fn program(name: &str) -> Result<Command> {
    let path = crate::tools::executable(name).with_context(|| {
        t("script.toolMissing").replace("{program}", &format!("{name}{}", env::consts::EXE_SUFFIX))
    })?;
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command.stdin(Stdio::null());
    Ok(command)
}

pub struct Svn {
    pub(crate) remote: Option<crate::sidebar::remote::Remote>,
    root: PathBuf,
}

impl Svn {
    pub fn new(root: PathBuf) -> Self {
        Self { root, remote: None }
    }
    pub(crate) fn workspace(root: PathBuf, remote: Option<crate::sidebar::remote::Remote>) -> Self {
        Self { root, remote }
    }

    pub fn is_versioned_dir(&self) -> bool {
        self.item("wc-root", ".").is_ok()
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.run_in(&self.root, args, None)
    }

    fn run_in(&self, cwd: &Path, args: &[&str], input: Option<&str>) -> Result<Vec<u8>> {
        if let Some(remote) = &self.remote {
            ensure!(cwd == self.root, t("script.outsideProject"));
            return remote.svn(args, input);
        }
        let mut cmd = program("svn")?;
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        if *MISSING_LOCALE {
            cmd.env("LC_ALL", "C.UTF-8");
        }
        cmd.current_dir(cwd).arg("--non-interactive").args(args);
        let result = if let Some(message) = input {
            let mut child = cmd
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let mut stdin = child.stdin.take().unwrap();
            // Drain both output pipes while sending a potentially long commit message.
            std::thread::scope(|scope| -> Result<_> {
                let writer = scope.spawn(move || stdin.write_all(message.as_bytes()));
                let output = child.wait_with_output()?;
                let written = writer.join().unwrap();
                if output.status.success() {
                    written?;
                }
                Ok(output)
            })?
        } else {
            cmd.output()?
        };
        let stderr = decode(&result.stderr);
        let error = stderr.trim();
        if !result.status.success() {
            if error.contains("E721113") {
                bail!("{}\n{error}", t("script.windowsEncoding"))
            }
            if error.is_empty() {
                bail!("svn {}: {}", args[0], result.status)
            }
            bail!("{error}")
        }
        if !error.is_empty() {
            eprintln!("{error}");
        }
        Ok(result.stdout)
    }

    fn xml(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8(self.run(args)?)?)
    }

    fn item(&self, field: &str, name: &str) -> Result<String> {
        let value = self.run(&["info", "--show-item", field, "--", &peg(name)])?;
        Ok(decode(&value).trim_end_matches(['\r', '\n']).into())
    }

    /// Validate user-supplied paths before they become SVN targets or editor arguments.
    pub fn local_path(&self, name: &str) -> Result<String> {
        if let Some(remote) = &self.remote {
            return remote.relative(name);
        }
        let path = Path::new(name);
        let relative = if path.is_absolute() {
            path.strip_prefix(&self.root)
                .map_err(|_| anyhow::anyhow!(t("script.outsideProject")))?
        } else {
            path
        };
        let mut checked = self.root.clone();
        let mut local = PathBuf::new();
        for component in relative.components() {
            match component {
                Component::CurDir => continue,
                Component::Normal(part) => {
                    ensure!(!part.eq_ignore_ascii_case(".svn"), t("script.regularFile"));
                    checked.push(part);
                    ensure!(!checked.is_symlink(), t("script.regularFile"));
                    local.push(part);
                }
                _ => bail!(t("script.outsideProject")),
            }
        }
        if local.as_os_str().is_empty() {
            return Ok(".".into());
        }
        #[cfg(windows)]
        if let Some(parent) = checked.parent()
            && parent.exists()
        {
            // Directory junctions can point out of the working copy.
            ensure!(
                parent
                    .canonicalize()?
                    .starts_with(self.root.canonicalize()?),
                t("script.outsideProject")
            );
        }
        Ok(local.to_str().context(t("script.utf8Only"))?.to_owned())
    }
}

fn peg(name: &str) -> String {
    format!("./{name}@")
}

fn unquote(value: &str) -> Result<String> {
    Ok(percent_decode_str(value).decode_utf8()?.into_owned())
}

fn decode(bytes: &[u8]) -> String {
    #[cfg(windows)]
    if std::str::from_utf8(bytes).is_err()
        && let Some(text) = windows::decode(bytes)
    {
        return text;
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn child_text<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    node.children()
        .find(|c| c.has_tag_name(name))
        .and_then(|c| c.text())
        .unwrap_or("")
}
