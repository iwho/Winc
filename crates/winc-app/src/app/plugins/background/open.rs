//! 检查插件命令生成的文件或输出的文件夹并决定打开方式。

use std::collections::VecDeque;

use super::*;
use crate::app::plugins::inputs::paths::relative_to_folder;

/// 相对路径始终以命令的基准目录 `folder` 为准。绝对路径还可指向工作目录 `dir` 内的产物。
pub(super) fn destination(folder: &Path, dir: PathBuf, output: String) -> Option<Destination> {
    let (base, relative, working) = if let Some(relative) = relative_to_folder(folder, &output) {
        (folder.to_owned(), relative, (dir != folder).then_some(dir))
    } else if dir != folder
        && let Some(relative) = relative_to_folder(&dir, &output)
    {
        (dir, relative, None)
    } else {
        (folder.to_owned(), output, None)
    };
    winc_config::plugin::relative_path(&relative)?;
    let path = winc_backend::join(&base, &relative);
    let working = working.filter(|dir| fs::path_inside(&path, dir));
    Some(Destination::Open {
        path,
        base,
        working,
    })
}

pub(super) enum OutputFile {
    Editor(PathBuf, Box<winc_editor::Opened>),
    External(PathBuf),
    Error(String),
}

impl OutputFile {
    pub(super) fn read(path: PathBuf, base: &Path, working: Option<&Path>) -> Self {
        let display = || winc_backend::display(&path).unwrap_or_else(|| path.display().to_string());
        let resolved = match output_path(&path, base, working) {
            Ok(resolved) => resolved,
            Err(error) if fs::is_absent(&error) => {
                return Self::Error(t!(
                    "settings-plugin-command-output-missing",
                    path = display()
                ));
            }
            Err(error) => {
                return Self::Error(t!(
                    "settings-plugin-command-output-open-failed",
                    path = display(),
                    error = error.to_string()
                ));
            }
        };
        let opened = winc_editor::Document::read_any(&resolved);
        if opened.can_open_in_editor() {
            Self::Editor(path, Box::new(opened))
        } else if fs::is_file(&resolved) {
            let safe = if winc_backend::is_remote(&resolved) {
                safe_external_output(&resolved)
                    && has_safe_external_extension(&path)
                    && fs::symlink_metadata(&path).is_ok_and(|m| !m.is_symlink())
            } else {
                safe_external_output(&resolved)
            };
            if safe {
                Self::External(shell_external_path(resolved))
            } else {
                Self::Error(t!(
                    "settings-plugin-command-output-open-failed",
                    path = display(),
                    error = io::Error::from(io::ErrorKind::PermissionDenied).to_string()
                ))
            }
        } else {
            Self::Error(t!(
                "settings-plugin-command-output-missing",
                path = display()
            ))
        }
    }
}

/// Windows 上 `ShellExecuteW` 不接受 `\\?\` verbatim 前缀，去掉前缀但仍保留已规范化的目标路径。
fn shell_external_path(resolved: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(s) = resolved.to_str() {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    resolved
}

/// 检查文件名后缀是否属于允许交给系统默认应用打开的非可执行文档与媒体类型。
fn has_safe_external_extension(path: &Path) -> bool {
    const SAFE_EXTENSIONS: &[&str] = &[
        "pdf", "epub", "rtf", "docx", "xlsx", "pptx", "odt", "ods", "odp", "key", "pages",
        "numbers", "doc", "xls", "ppt", "csv", "tsv", "zip", "tar", "gz", "tgz", "bz2", "xz", "7z",
        "rar", "zst", "ps", "eps", "dvi", "djvu", "psd", "ai", "sketch", "fig", "xcf", "kra",
        "stl", "obj", "glb", "gltf", "3mf", "sqlite", "db", "png", "jpg", "jpeg", "gif", "webp",
        "bmp", "ico", "tif", "tiff", "avif", "heic", "heif", "mp3", "wav", "ogg", "flac", "m4a",
        "aac", "opus", "mid", "midi", "wma", "aiff", "mp4", "mov", "webm", "mkv", "avi", "m4v",
        "wmv", "flv", "3gp", "ts",
    ];
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| {
            let lower = ext.to_ascii_lowercase();
            SAFE_EXTENSIONS.contains(&lower.as_str())
        })
}

/// 仅允许由系统默认应用打开非可执行的文档与媒体文件；兼容 exFAT/SMB 默认带执行位的情况。
fn safe_external_output(resolved: &Path) -> bool {
    if !has_safe_external_extension(resolved) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(resolved) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    if meta.unix.is_some_and(|u| u.mode & 0o111 != 0) {
        // 无法读取头部魔数时按不可信拒绝，避免 `0111` 等不可读可执行文件被放行。
        let Ok((head, _)) = fs::read_range(resolved, 0, 4) else {
            return false;
        };
        if is_executable_magic(&head) {
            return false;
        }
    }
    true
}

fn is_executable_magic(head: &[u8]) -> bool {
    head.starts_with(b"#!")
        || head.starts_with(b"\x7fELF")
        || head.starts_with(b"MZ")
        || matches!(
            head,
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
                | [0xbe, 0xba, 0xfe, 0xca]
        )
}

/// 返回命令输出的最后一个非空行所指的文件夹，该文件夹须在工作目录 `dir` 以内。不能打开时返回
/// 通知文字，其中的机密值 `mask` 已遮盖。
pub(super) fn output_folder(dir: &Path, text: &str, mask: &[String]) -> Result<PathBuf, String> {
    let Some(line) = text.lines().map(str::trim).rfind(|line| !line.is_empty()) else {
        return Err(t!("settings-plugin-command-output-folder-empty").to_owned());
    };
    let mut shown = line.to_owned();
    super::super::secrets::mask(&mut shown, mask, false);
    let checked = super::super::inputs::paths::resolve_input_path(line, Some(dir))
        .ok_or_else(outside)
        .and_then(|(path, _)| folder_path(dir, &path).map(|()| path));
    checked.map_err(|error| {
        if is_outside(&error) {
            t!(
                "settings-plugin-command-output-folder-outside",
                path = shown
            )
        } else if fs::is_absent(&error) {
            t!(
                "settings-plugin-command-output-folder-missing",
                path = shown
            )
        } else {
            t!(
                "settings-plugin-command-output-folder-failed",
                path = shown,
                error = error.to_string()
            )
        }
    })
}

/// 检查 `path` 是 `dir` 本身或其中的文件夹，解析符号链接后也不出 `dir`。
fn folder_path(dir: &Path, path: &Path) -> io::Result<()> {
    if fs::metadata(&contained(dir, path)?)?.kind.is_dir() {
        Ok(())
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

fn output_path(path: &Path, base: &Path, working: Option<&Path>) -> io::Result<PathBuf> {
    let resolved = match (contained(base, path), working) {
        (Err(error), Some(dir)) if is_outside(&error) => contained(dir, path)?,
        (result, _) => result?,
    };
    if fs::metadata(&resolved)?.kind.is_file() {
        Ok(resolved)
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// 返回 `path` 解析符号链接后的路径，不在 `base` 以内时返回 [`outside`] 的错误。
fn contained(base: &Path, path: &Path) -> io::Result<PathBuf> {
    if let Some(root) = winc_backend::locate(base) {
        let at = winc_backend::locate(path).ok_or_else(outside)?;
        let relative = at.relative_to(&root).ok_or_else(outside)?;
        let relative = std::str::from_utf8(relative).map_err(|_| outside())?;
        let root = std::str::from_utf8(&root.path).map_err(|_| outside())?;
        return remote_contained(base, root, relative, &|| Ok(()));
    }
    let resolved = winc_config::files::canonicalize(path)?;
    let base = winc_config::files::canonicalize(base)?;
    if !winc_backend::fs::path_inside(&resolved, &base) {
        return Err(outside());
    }
    Ok(resolved)
}

/// 路径解析后不在基准目录以内。
#[derive(Debug)]
struct Outside;

impl std::fmt::Display for Outside {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t!("settings-plugin-command-output-path"))
    }
}

impl std::error::Error for Outside {}

fn outside() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, Outside)
}

fn is_outside(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Outside>())
}

/// 逐段解析远端路径 `relative`（跟随符号链接不超过 40 层且不逃出 `base`/`root`），每段调用 `check`。
pub(in crate::app::plugins) fn remote_contained(
    base: &Path,
    root: &str,
    relative: &str,
    check: &dyn Fn() -> io::Result<()>,
) -> io::Result<PathBuf> {
    remote_contained_with(
        base,
        root,
        relative,
        check,
        |p| fs::symlink_metadata(p),
        |p| fs::read_link(p),
    )
}

/// 同 [`remote_contained`]，允许调用方传入绑定会话与超时的元数据与符号链接读取函数。
pub(in crate::app::plugins) fn remote_contained_with(
    base: &Path,
    root: &str,
    relative: &str,
    check: &dyn Fn() -> io::Result<()>,
    symlink_metadata: impl Fn(&Path) -> io::Result<fs::Metadata>,
    read_link: impl Fn(&Path) -> io::Result<PathBuf>,
) -> io::Result<PathBuf> {
    let root = root.trim_end_matches('/');
    let mut pending: VecDeque<String> = relative.split('/').map(str::to_owned).collect();
    let mut resolved = base.to_path_buf();
    let mut links = 0;
    while let Some(segment) = pending.pop_front() {
        check()?;
        match segment.as_str() {
            "" | "." => continue,
            ".." if resolved != base => {
                resolved.pop();
                continue;
            }
            ".." => return Err(outside()),
            _ => {}
        }
        let child = winc_backend::join(&resolved, &segment);
        if !symlink_metadata(&child)?.is_symlink() {
            resolved = child;
            continue;
        }
        links += 1;
        if links > 40 {
            return Err(outside());
        }
        let target = read_link(&child)?;
        let target = target.to_str().ok_or_else(outside)?;
        let target = if target.starts_with('/') {
            resolved = base.to_path_buf();
            if root.is_empty() {
                target
            } else {
                let tail = target.strip_prefix(root).ok_or_else(outside)?;
                if tail.is_empty() || tail.starts_with('/') {
                    tail
                } else {
                    return Err(outside());
                }
            }
        } else {
            target
        };
        for part in target.rsplit('/') {
            pending.push_front(part.to_owned());
        }
    }
    Ok(resolved)
}

/// 基准目录里有同名旧产物时，相对路径仍指向它，绝对路径则可指向链接到项目外的工作目录。
#[cfg(all(test, unix))]
#[test]
fn command_outputs_keep_their_target_with_a_linked_working_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = winc_config::files::canonicalize(temp.path()).unwrap();
    let project = root.join("project");
    let exports = root.join("exports");
    let dir = project.join("out");
    for folder in [&project, &exports] {
        std::fs::create_dir(folder).unwrap();
        std::fs::write(folder.join("report.pdf"), b"pdf").unwrap();
    }
    std::os::unix::fs::symlink(&exports, &dir).unwrap();
    let resolve = |output: &Path| {
        let target = destination(&project, dir.clone(), output.to_str().unwrap().to_owned());
        let Some(Destination::Open {
            path,
            base,
            working,
        }) = target
        else {
            panic!()
        };
        output_path(&path, &base, working.as_deref())
    };
    let file = Path::new("report.pdf");
    assert_eq!(resolve(file).unwrap(), project.join(file));
    assert_eq!(resolve(&dir.join(file)).unwrap(), exports.join(file));
    let outside = root.join(file);
    std::fs::write(&outside, b"other").unwrap();
    std::os::unix::fs::symlink(outside, dir.join("other.pdf")).unwrap();
    assert!(is_outside(&resolve(&dir.join("other.pdf")).unwrap_err()));
}

#[cfg(test)]
#[test]
fn external_output_rejects_executables_and_allows_safe_documents() {
    let dir = tempfile::tempdir().unwrap();
    let read = |name: &str| OutputFile::read(dir.path().join(name), dir.path(), None);
    let doc = dir.path().join("slide.odp");
    std::fs::write(&doc, b"PK\x03\x04\0binary").unwrap();
    assert!(matches!(read("slide.odp"), OutputFile::External(_)));

    for name in ["run.sh", "run.command", "run.exe", "run.bat"] {
        let bad = dir.path().join(name);
        std::fs::write(&bad, b"\0\x01\x02binary").unwrap();
        assert!(
            matches!(read(name), OutputFile::Error(_)),
            "{name} should be rejected"
        );
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // exFAT/SMB 卷可能为所有文件带上执行位：非可执行魔数的 `.odp` 应放行。
        std::fs::set_permissions(&doc, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(read("slide.odp"), OutputFile::External(_)));
        // 带执行位且头部为脚本/ELF 魔数的伪装文件必须拒绝。
        for (name, bytes) in [
            ("sh.odp", &b"#!/bin/sh\n\0binary"[..]),
            ("elf.odp", &b"\x7fELF\0\x01\x02"[..]),
        ] {
            let evil = dir.path().join(name);
            std::fs::write(&evil, bytes).unwrap();
            std::fs::set_permissions(&evil, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                matches!(read(name), OutputFile::Error(_)),
                "{name} should be rejected"
            );
        }
        // 指向安全文档的 `.exe` 符号链接不得以 `.exe` 路径打开，只能返回规范化后的目标文件。
        let link = dir.path().join("alias.exe");
        std::os::unix::fs::symlink(&doc, &link).unwrap();
        let canonical_doc = std::fs::canonicalize(&doc).unwrap();
        match read("alias.exe") {
            OutputFile::External(target) => assert_eq!(target, canonical_doc),
            _ => panic!("expected canonical safe target path"),
        }
        assert!(!has_safe_external_extension(&link));
        // 不可读且带执行位的文件应失败关闭。
        let unreadable = dir.path().join("blind.odp");
        std::fs::write(&unreadable, b"PK\x03\x04\0binary").unwrap();
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o111)).unwrap();
        if std::fs::File::open(&unreadable).is_err() {
            assert!(matches!(read("blind.odp"), OutputFile::Error(_)));
        }
    }
}
