//! Personal Harness 集成配置项的读写规则。

use super::*;

fn read_usize_field(
    value: &Json,
    name: &str,
    range: std::ops::RangeInclusive<f32>,
    label: &str,
    problems: &mut Problems,
) -> Option<usize> {
    read_number(value, name, range, label, problems)
        .filter(|value| {
            if value.fract() != 0.0 {
                problems.with_value(t!(
                    "config-not-integer",
                    name = name,
                    value = value.to_string()
                ));
                return false;
            }
            true
        })
        .map(|value| value as usize)
}

/// `harness` 一节。
pub(super) const HARNESS: &[Field] = &[
    bool_field!("enabled", harness_enabled),
    string_field!("dir", harness_dir),
    string_field!("executable", harness_executable),
    bool_field!("generalEnabled", harness_general_enabled),
    bool_field!("personalEnabled", harness_personal_enabled),
    bool_field!("recallEnabled", harness_recall_enabled),
    Field {
        key: "maxMemories",
        hint: Hint::Number,
        read: |config, value, name, problems| {
            config.harness_max_memories = read_usize_field(
                value,
                name,
                Config::HARNESS_MAX_MEMORIES_RANGE,
                t!("settings-harness-max-memories"),
                problems,
            );
        },
        write: |config| config.harness_max_memories.map(|v| Json::Number(v as f64)),
    },
    Field {
        key: "maxTokens",
        hint: Hint::Number,
        read: |config, value, name, problems| {
            config.harness_max_tokens = read_usize_field(
                value,
                name,
                Config::HARNESS_MAX_TOKENS_RANGE,
                t!("settings-harness-max-tokens"),
                problems,
            );
        },
        write: |config| config.harness_max_tokens.map(|v| Json::Number(v as f64)),
    },
    Field {
        key: "timeoutMs",
        hint: Hint::Number,
        read: |config, value, name, problems| {
            let label = t!("settings-harness-timeout-ms");
            config.harness_timeout_ms =
                read_u64(value, name, Config::HARNESS_TIMEOUT_MS_RANGE, label, problems);
        },
        write: |config| config.harness_timeout_ms.map(|v| Json::Number(v as f64)),
    },
    bool_field!("learnEnabled", harness_learn_enabled),
    bool_field!("learnAsync", harness_learn_async),
    bool_field!("allowExternal", harness_allow_external),
];
