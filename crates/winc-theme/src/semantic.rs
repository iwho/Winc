//! 主题按细分类别和语言单独指定的颜色与字体样式，即主题文件中的 `semanticTokenColors`。

use std::collections::HashMap;

use winc_config::Json;
use winc_syntax::{LanguageKey, TokenKind, TokenScope, token_class};

use super::{Color, TokenStyle};

/// 一条规则。保留选择器原文供导出时使用。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Rule {
    selector: String,
    kind: TokenKind,
    scope: TokenScope,
    pub(super) paint: Paint,
}

impl Rule {
    /// 不认识选择器时返回 `None`，不合法的取值由调用方通过 [`Self::is_empty`] 识别。
    pub(super) fn new(selector: &str, value: &Json) -> Option<Self> {
        let selector = selector.trim();
        let (name, language) = match selector.split_once(':') {
            Some((name, language)) if !language.trim().is_empty() => {
                (name.trim(), Some(language.trim()))
            }
            Some(_) => return None,
            None => (selector, None),
        };
        let (kind, scope) = token_class(name)?;
        Some(Self {
            selector: selector.to_owned(),
            kind,
            scope: scope.in_language(language.map(LanguageKey::of).unwrap_or_default()),
            paint: Paint::parse(value).unwrap_or_default(),
        })
    }

    /// 规则是否没有给出有效的颜色和字体样式。
    pub(super) fn is_empty(&self) -> bool {
        self.paint == Paint::default()
    }

    /// 写成主题文件中的一项。单独设置的粗体或斜体必须保留为布尔值，避免覆盖另一项。
    pub(super) fn json(&self, hex: impl Fn(Color) -> String) -> String {
        let key = Json::String(self.selector.clone()).compact();
        let Paint {
            color,
            bold,
            italic,
        } = self.paint;
        let style = match (bold, italic) {
            (Some(bold), Some(italic)) => {
                format!(r#""fontStyle": "{}""#, TokenStyle { bold, italic }.flags())
            }
            (Some(bold), None) => format!(r#""bold": {bold}"#),
            (None, Some(italic)) => format!(r#""italic": {italic}"#),
            (None, None) => return format!("{key}: {}", hex(color.expect("纯颜色规则"))),
        };
        match color {
            Some(color) => format!(r#"{key}: {{ "foreground": {}, {style} }}"#, hex(color)),
            None => format!("{key}: {{ {style} }}"),
        }
    }
}

/// 规则按属性继承，`None` 表示未指定，`Some(false)` 显式取消样式。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Paint {
    pub(super) color: Option<Color>,
    bold: Option<bool>,
    italic: Option<bool>,
}

impl Paint {
    fn parse(value: &Json) -> Option<Self> {
        let color = |value: &Json| value.as_str().and_then(super::custom::parse_color);
        if value.as_object().is_none() {
            return Some(Self {
                color: color(value),
                ..Self::default()
            });
        }
        let foreground = match value.get("foreground") {
            Some(value) => Some(color(value)?),
            None => None,
        };
        let style = value
            .get("fontStyle")
            .and_then(Json::as_str)
            .and_then(|text| TokenStyle::from_font_style(text).0);
        Some(Self {
            color: foreground,
            bold: value
                .get("bold")
                .and_then(Json::as_bool)
                .or(style.map(|s| s.bold)),
            italic: value
                .get("italic")
                .and_then(Json::as_bool)
                .or(style.map(|s| s.italic)),
        })
    }

    fn or(self, other: Self) -> Self {
        Self {
            color: self.color.or(other.color),
            bold: self.bold.or(other.bold),
            italic: self.italic.or(other.italic),
        }
    }
}

/// 一种语言的规则，基础类别和细分类别分别按编号存放。
#[derive(Debug, Clone, PartialEq)]
struct Table {
    kinds: [Paint; TokenKind::Separator as usize + 1],
    scopes: Vec<Paint>,
}

impl Default for Table {
    fn default() -> Self {
        Self {
            kinds: Default::default(),
            scopes: vec![Paint::default(); TokenScope::count()],
        }
    }
}

impl Table {
    fn insert(&mut self, rule: &Rule) {
        let slot = if rule.scope.kind().is_some() {
            &mut self.scopes[rule.scope.index()]
        } else {
            &mut self.kinds[rule.kind as usize]
        };
        *slot = slot.or(rule.paint);
    }

    /// 先匹配带修饰符的规则，再按语言、细分类别和基础类别依次取值。
    fn resolve(&self, global: &Self) -> Self {
        let mut out = Self::default();
        for (i, kind) in out.kinds.iter_mut().enumerate() {
            *kind = self.kinds[i].or(global.kinds[i]);
        }
        let mut resolve = |target: TokenScope, scope: TokenScope, second: Option<TokenScope>| {
            let mut modified = Paint::default();
            let mut plain = Paint::default();
            for table in [self, global] {
                for at in std::iter::successors(Some(scope), |s| s.parent()).chain(second) {
                    let paint = table.scopes[at.index()];
                    if at.has_modifier() {
                        modified = modified.or(paint);
                    } else {
                        plain = plain.or(paint);
                    }
                }
                plain = plain.or(table.kinds[scope.kind().unwrap() as usize]);
            }
            out.scopes[target.index()] = modified.or(plain);
        };
        for scope in TokenScope::named_scopes() {
            resolve(scope, scope, None);
        }
        for (combined, first, second) in TokenScope::combinations() {
            resolve(combined, first, Some(second));
        }
        out
    }
}

/// 全部规则及由其算出的各语言取值。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SemanticColors {
    pub(super) rules: Vec<Rule>,
    global: Table,
    languages: HashMap<LanguageKey, Table>,
}

impl SemanticColors {
    /// 每条规则只登记一次，无单独规则的语言共用全局表。
    pub(super) fn new(rules: Vec<Rule>) -> Option<Self> {
        if rules.is_empty() {
            return None;
        }
        let mut global = Table::default();
        let mut languages = HashMap::<LanguageKey, Table>::new();
        for rule in &rules {
            let key = rule.scope.language();
            if key == LanguageKey::default() {
                global.insert(rule);
            } else {
                languages.entry(key).or_default().insert(rule);
            }
        }
        for table in languages.values_mut() {
            *table = table.resolve(&global);
        }
        Some(Self {
            rules,
            global: global.resolve(&Table::default()),
            languages,
        })
    }

    fn paint(&self, kind: TokenKind, scope: TokenScope) -> Paint {
        let table = self
            .languages
            .get(&scope.language())
            .unwrap_or(&self.global);
        table.scopes[scope.index()].or(table.kinds[kind as usize])
    }

    /// 返回规则为记号指定的颜色。
    pub(super) fn color(&self, kind: TokenKind, scope: TokenScope) -> Option<Color> {
        self.paint(kind, scope).color
    }

    /// 按属性补齐规则未指定的样式。
    pub(super) fn style(&self, kind: TokenKind, scope: TokenScope, base: TokenStyle) -> TokenStyle {
        let paint = self.paint(kind, scope);
        TokenStyle {
            bold: paint.bold.unwrap_or(base.bold),
            italic: paint.italic.unwrap_or(base.italic),
        }
    }
}
