//! 按分隔符分列的表格（CSV、TSV）的着色：每一列一种颜色，循环使用 [`COLUMN_KINDS`]，分隔符
//! 颜色较淡（[`TokenKind::Separator`]）。
//!
//! 按原文排布和按列对齐共用 [`Highlighter::column_tokens`] 生成的词法单元。

use winc_core::text::Fields;

use crate::{Highlighter, Token, TokenKind, TokenScope};

/// 各列依次使用的着色类别，超过 6 列时从头循环。
const COLUMN_KINDS: [TokenKind; 6] = [
    TokenKind::Text,
    TokenKind::Keyword,
    TokenKind::String,
    TokenKind::Function,
    TokenKind::Number,
    TokenKind::Builtin,
];

impl Highlighter {
    /// 为以 `separator` 分列的一行 `chars` 着色，结果写入 `tokens`（先清空）。
    ///
    /// 第 `i` 列（从 0 起）按 `COLUMN_KINDS[i % 6]` 着色，分隔符按 [`TokenKind::Separator`] 着色。
    /// 分列规则和 `open`（这一行开头所在的引号内字段）见 [`Fields`]，与按列对齐相同。
    pub fn column_tokens(
        &self,
        chars: &[char],
        separator: char,
        open: Option<usize>,
        tokens: &mut Vec<Token>,
    ) {
        tokens.clear();
        let (mut at, mut start) = (Fields::new(open), 0);
        let scope = TokenScope::PLAIN.in_language(self.language_key());
        let push = |tokens: &mut Vec<Token>, start: usize, end: usize, kind: TokenKind| {
            if end > start {
                tokens.push(Token {
                    start,
                    end,
                    kind,
                    scope,
                });
            }
        };
        for (i, &c) in chars.iter().enumerate() {
            let field = at.field;
            if at.separates(c, separator) {
                push(tokens, start, i, COLUMN_KINDS[field % COLUMN_KINDS.len()]);
                push(tokens, i, i + 1, TokenKind::Separator);
                start = i + 1;
            }
        }
        push(
            tokens,
            start,
            chars.len(),
            COLUMN_KINDS[at.field % COLUMN_KINDS.len()],
        );
    }
}
