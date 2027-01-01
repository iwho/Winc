//! 按扩展名、文件名、目录名或终端程序名匹配的图标。文件和目录使用插件内的 SVG，终端程序
//! 也可以使用 Winc 内置图标。

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::interface::{ButtonIcon, button_icon, svg_path};
use super::issue::{Expected, Issue, Reason, required, strings, unknown_keys};
use super::keys::{AGENT_ICON_FIELDS, DIRECTORY_ICON_FIELDS, FILE_ICON_FIELDS};
use super::{Json, check_extensions, check_file_names};

/// 一个图标条目中 `extensions`、`fileNames`、`directoryNames` 和 `names` 各自最多的项数。
pub const MAX_FILE_ICON_NAMES: usize = 128;

/// 终端程序名的字节上限，与 OSC 7501 中的 `app` 相同。
pub const MAX_AGENT_NAME: usize = 32;

/// 一个文件图标条目：一个 SVG 文件，及其应用到的扩展名和完整文件名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIcon {
    /// 相对于插件目录的 SVG 文件。
    pub icon: PathBuf,
    /// 小写的无点号扩展名，可含多段。
    pub extensions: Vec<String>,
    /// 完整文件名，区分大小写。
    pub file_names: Vec<String>,
}

/// 一个目录图标条目：一个 SVG 文件，及其应用到的完整目录名。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryIcon {
    /// 相对于插件目录的 SVG 文件。
    pub icon: PathBuf,
    /// 完整目录名，区分大小写。
    pub directory_names: Vec<String>,
}

/// 一个终端程序图标条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentIcon {
    /// 插件目录内的 SVG 或内置图标。
    pub icon: ButtonIcon,
    /// OSC 7501 的程序标识或可执行文件名，已去掉 Windows 启动后缀并转为小写。
    pub names: Vec<String>,
}

/// 返回用于匹配终端程序图标的名称，忽略 Windows 可执行文件和启动脚本的后缀。
pub fn agent_name(name: &str) -> &str {
    name.rsplit_once('.')
        .filter(|(_, ext)| {
            ["exe", "cmd", "ps1"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        })
        .map_or(name, |(stem, _)| stem)
}

/// 同一份清单中各类图标已经占用的名称。
#[derive(Debug, Default)]
pub(super) struct Taken {
    extensions: BTreeSet<String>,
    file_names: BTreeSet<String>,
    directory_names: BTreeSet<String>,
    agent_names: BTreeSet<String>,
}

/// 读取目录或程序图标必填的名称列表。
fn required_names(item: &Json, key: &'static str) -> Result<Vec<String>, Issue> {
    let values = strings(item, key)?;
    if values.is_empty() {
        required(item, key)?;
        return Err(Issue::from(Reason::Empty).at(key));
    }
    if values.len() > MAX_FILE_ICON_NAMES {
        return Err(Issue::from(Reason::TooMany(MAX_FILE_ICON_NAMES)).at(key));
    }
    Ok(values)
}

/// 先校验整个条目，通过后调用方才登记名称，以免无效条目占用后续条目的名称。
fn available(
    taken: &BTreeSet<String>,
    values: &[String],
    key: &'static str,
) -> Result<BTreeSet<String>, Issue> {
    let mut own = BTreeSet::new();
    for (index, name) in values.iter().enumerate() {
        if taken.contains(name) || !own.insert(name.clone()) {
            return Err(Issue::from(Reason::Duplicate(name.clone()))
                .index(index)
                .at(key));
        }
    }
    Ok(own)
}

impl FileIcon {
    pub(super) fn parse(
        item: &Json,
        taken: &mut Taken,
        notes: &mut Vec<Issue>,
    ) -> Result<Self, Issue> {
        if item.as_object().is_none() {
            return Err(Reason::Type(Expected::Object).into());
        }
        notes.extend(unknown_keys(item, FILE_ICON_FIELDS));
        let icon = svg_path(required(item, "icon")?).map_err(|issue| issue.at("icon"))?;
        let mut extensions = strings(item, "extensions")?;
        check_extensions(&extensions).map_err(|issue| issue.at("extensions"))?;
        let file_names = strings(item, "fileNames")?;
        check_file_names(&file_names).map_err(|issue| issue.at("fileNames"))?;
        for (list, key) in [
            (extensions.len(), "extensions"),
            (file_names.len(), "fileNames"),
        ] {
            if list > MAX_FILE_ICON_NAMES {
                return Err(Issue::from(Reason::TooMany(MAX_FILE_ICON_NAMES)).at(key));
            }
        }
        if extensions.is_empty() && file_names.is_empty() {
            return Err(Reason::NeedsAny(&["extensions", "fileNames"]).into());
        }
        extensions
            .iter_mut()
            .for_each(|ext| ext.make_ascii_lowercase());
        let new_extensions = available(&taken.extensions, &extensions, "extensions")?;
        let new_names = available(&taken.file_names, &file_names, "fileNames")?;
        taken.extensions.extend(new_extensions);
        taken.file_names.extend(new_names);
        Ok(Self {
            icon,
            extensions,
            file_names,
        })
    }
}

impl DirectoryIcon {
    pub(super) fn parse(
        item: &Json,
        taken: &mut Taken,
        notes: &mut Vec<Issue>,
    ) -> Result<Self, Issue> {
        if item.as_object().is_none() {
            return Err(Reason::Type(Expected::Object).into());
        }
        notes.extend(unknown_keys(item, DIRECTORY_ICON_FIELDS));
        let icon = svg_path(required(item, "icon")?).map_err(|issue| issue.at("icon"))?;
        let directory_names = required_names(item, "directoryNames")?;
        check_file_names(&directory_names).map_err(|issue| issue.at("directoryNames"))?;
        let own = available(&taken.directory_names, &directory_names, "directoryNames")?;
        taken.directory_names.extend(own);
        Ok(Self {
            icon,
            directory_names,
        })
    }
}

impl AgentIcon {
    pub(super) fn parse(
        item: &Json,
        taken: &mut Taken,
        notes: &mut Vec<Issue>,
    ) -> Result<Self, Issue> {
        if item.as_object().is_none() {
            return Err(Reason::Type(Expected::Object).into());
        }
        notes.extend(unknown_keys(item, AGENT_ICON_FIELDS));
        let icon = button_icon(required(item, "icon")?).map_err(|issue| issue.at("icon"))?;
        let mut names = required_names(item, "names")?;
        for (index, name) in names.iter_mut().enumerate() {
            let error = |reason| Issue::from(reason).index(index).at("names");
            if name.len() > MAX_AGENT_NAME {
                return Err(error(Reason::TooLong(MAX_AGENT_NAME)));
            }
            let stem = agent_name(name);
            if stem.is_empty()
                || !stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
            {
                return Err(error(Reason::BadProgram(name.clone())));
            }
            let len = stem.len();
            name.truncate(len);
            name.make_ascii_lowercase();
        }
        let own = available(&taken.agent_names, &names, "names")?;
        taken.agent_names.extend(own);
        Ok(Self { icon, names })
    }
}
