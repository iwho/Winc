use super::*;
use std::{collections::BTreeSet, fs, io};

#[derive(Default)]
pub(crate) struct HomeTree {
    pub root: PathBuf,
    expanded: BTreeSet<PathBuf>,
    pub edit: Option<(HomeAction, PathBuf, TextField)>,
    pub pending: Option<(PathBuf, Instant)>,
}

/// Bot Home 文件管理操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeAction {
    /// 创建文件。
    File,
    /// 创建目录。
    Folder,
    /// 修改名称。
    Rename,
    /// 删除文件或空目录。
    Delete,
}

impl HomeAction {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::File => t!("ade-home-action-new-file"),
            Self::Folder => t!("ade-home-action-new-folder"),
            Self::Rename => t!("ade-home-action-rename"),
            Self::Delete => t!("ade-home-action-confirm-delete"),
        }
    }
}

fn managed(relative: &Path) -> bool {
    matches!(
        relative.to_str(),
        Some("AGENTS.md" | "CLAUDE.md" | "bot.json")
    )
}

pub(super) fn check(root: &Path, path: &Path) -> io::Result<fs::FileType> {
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    let mut current = root.to_owned();
    let mut kind = fs::symlink_metadata(root)?.file_type();
    for part in relative.components() {
        if !kind.is_dir() || !matches!(part, std::path::Component::Normal(_)) {
            return Err(io::Error::other(t!("ade-home-err-invalid-dir")));
        }
        current.push(part);
        kind = fs::symlink_metadata(&current)?.file_type();
    }
    if !kind.is_dir() && !kind.is_file() {
        return Err(io::Error::other(t!("ade-home-err-symlink")));
    }
    Ok(kind)
}

impl HomeTree {
    pub fn toggle(&mut self, path: PathBuf) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path);
        }
    }

    pub fn list(&mut self, root: &Path) -> Vec<BotHomeFileEntry> {
        if root != self.root {
            *self = Self {
                root: root.into(),
                ..Self::default()
            };
        }
        let mut out = Vec::new();
        self.visit(root, BotHomeFileGroup::Other, 0, &mut out);
        out
    }

    fn visit(
        &self,
        dir: &Path,
        parent: BotHomeFileGroup,
        depth: usize,
        out: &mut Vec<BotHomeFileEntry>,
    ) {
        if check(&self.root, dir).is_err() {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut children = Vec::new();
        for e in entries.flatten() {
            let Ok(kind) = e.file_type() else { continue };
            if !kind.is_dir() && !kind.is_file() {
                continue;
            }
            let path = e.path();
            let title = e.file_name().to_string_lossy().into_owned();
            if depth == 0
                && matches!(title.as_str(), ".agents" | ".claude")
                && fs::read_dir(&path).is_ok_and(|mut it| {
                    it.all(|item| {
                        item.is_ok_and(|f| f.file_name() == "skills" && f.path().is_symlink())
                    })
                })
            {
                continue;
            }
            let managed = depth == 0 && managed(Path::new(&title));
            let group = if depth > 0 {
                parent
            } else if managed || title == "SOUL.md" {
                BotHomeFileGroup::Core
            } else {
                match title.as_str() {
                    "memory" | "MEMORY.md" => BotHomeFileGroup::Memory,
                    "skills" => BotHomeFileGroup::Skill,
                    _ => BotHomeFileGroup::Other,
                }
            };
            let expanded = kind.is_dir() && self.expanded.contains(&path);
            children.push(BotHomeFileEntry {
                path,
                title,
                group,
                depth,
                managed,
                expanded,
                directory: kind.is_dir(),
            });
        }
        children.sort_by(|a, b| (!a.directory, &a.title).cmp(&(!b.directory, &b.title)));
        for child in children {
            let path = child.path.clone();
            let group = child.group;
            let expanded = child.expanded;
            out.push(child);
            if expanded {
                self.visit(&path, group, depth + 1, out);
            }
        }
    }

    pub fn apply(&mut self) -> io::Result<()> {
        let Some((action, path, field)) = &self.edit else {
            return Ok(());
        };
        let kind = check(&self.root, path)?;
        let relative = path.strip_prefix(&self.root).map_err(io::Error::other)?;
        if matches!(action, HomeAction::Rename | HomeAction::Delete)
            && (relative.as_os_str().is_empty() || managed(relative))
        {
            return Err(io::Error::other(t!("ade-home-err-managed")));
        }
        if *action == HomeAction::Delete {
            if kind.is_dir() {
                fs::remove_dir(path)?
            } else {
                fs::remove_file(path)?
            }
        } else {
            let name = field.text().trim();
            if name.is_empty()
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control)
                || matches!(name, "." | "..")
            {
                return Err(io::Error::other(t!("ade-home-err-invalid-name")));
            }
            let dest = if *action == HomeAction::Rename {
                path.with_file_name(name)
            } else {
                path.join(name)
            };
            if dest.parent() == Some(&self.root) && managed(Path::new(name)) {
                return Err(io::Error::other(t!("ade-home-err-reserved")));
            }
            match action {
                HomeAction::File => {
                    fs::File::create_new(dest)?;
                }
                HomeAction::Folder => fs::create_dir(dest)?,
                HomeAction::Rename => match fs::symlink_metadata(&dest) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => fs::rename(path, dest)?,
                    Err(e) => return Err(e),
                    Ok(_) => return Err(io::Error::other(t!("ade-home-err-exists"))),
                },
                HomeAction::Delete => unreachable!(),
            }
            if *action != HomeAction::Rename {
                self.expanded.insert(path.clone());
            }
        }
        self.edit = None;
        Ok(())
    }
    pub fn editable(&self, path: &Path) -> bool {
        check(&self.root, path).is_ok_and(|k| k.is_file())
            && path.strip_prefix(&self.root).is_ok_and(|p| !managed(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manage_files_without_overwriting_or_following_links() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "winc-tree-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root)?;
        let mut tree = HomeTree::default();
        tree.list(&root);
        let mut apply = |action, path: &Path, name: &str| {
            let mut field = TextField::default();
            field.set_text(name);
            tree.edit = Some((action, path.into(), field));
            tree.apply()
        };
        apply(HomeAction::Folder, &root, "笔记")?;
        let dir = root.join("笔记");
        apply(HomeAction::File, &dir, "a")?;
        apply(HomeAction::File, &dir, "b")?;
        fs::write(dir.join("a"), "hello")?;
        assert!(apply(HomeAction::File, &dir, "a").is_err());
        assert!(apply(HomeAction::Rename, &dir.join("a"), "b").is_err());
        apply(HomeAction::Rename, &dir.join("a"), "c")?;
        assert_eq!(fs::read_to_string(dir.join("c"))?, "hello");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, root.join("alias"))?;
            assert!(apply(HomeAction::Delete, &root.join("alias/c"), "").is_err());
        }
        for name in ["b", "c"] {
            apply(HomeAction::Delete, &dir.join(name), "")?;
        }
        apply(HomeAction::Delete, &dir, "")?;
        assert!(tree.list(&root).is_empty());
        fs::remove_dir_all(root)
    }
}
