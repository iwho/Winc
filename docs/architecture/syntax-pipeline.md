# 语法高亮流水线

## 构建期

语言定义位于 `crates/winc-syntax/languages`。`xtask` 调用解析器读取 `.syntax`
文件和 `order.txt`，生成静态语言元数据与文件关联表。

```text
.syntax definitions
  → crates/winc-syntax/src/definition.rs
  → xtask/src/syntax.rs
  → crates/winc-syntax/src/lang/generated.rs
  → crates/winc-syntax/src/lang/generated
```

`crates/winc-syntax/src/lang/generated.rs` 和
`crates/winc-syntax/src/lang/generated` 是生成产物。修改语言行为时编辑定义，
然后运行生成命令，不要手工修补产物。

## 运行期

```text
file name / first line
  → Language detection
  → Highlighter cache (limn or runtime scanner)
  → Token ranges
  → winc-app theme colors
  → view rendering
```

内置语言主要由 `limn` 连续词法分析并在 `limn_cache` 中缓存紧凑的行内字符范围；
插件或运行时定义的语言通过 `runtime` 后台编译并匹配。

## 关键路径

| 职责 | 入口 |
| --- | --- |
| 语言注册和识别 | `crates/winc-syntax/src/lang.rs` |
| 语言定义解析 | `crates/winc-syntax/src/definition.rs` |
| 行状态与 token | `crates/winc-syntax/src/lexer.rs` |
| `limn` 缓存与行偏移映射 | `crates/winc-syntax/src/limn_cache.rs` |
| 运行时语言编译与匹配 | `crates/winc-syntax/src/runtime.rs` |
| 生成命令 | `xtask/src/syntax.rs` |

## 不变量

- 生成文件必须与 `crates/winc-syntax/languages` 中的定义一致。
- `crates/winc-syntax/src/lexer.rs` 输出的 `Token` 使用行内字符偏移，不越过行尾字符数。
- 语法层只产出 token 类别，不依赖主题或绘制。

## 验证

```text
cargo xtask syntax --check
cargo test -p winc-syntax
```

需要更新高亮快照或生成产物时运行 `cargo xtask syntax` 或按测试说明更新快照。
