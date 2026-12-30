//! 关联名称的表格编码。只携带可见名称，不导出内部记录 ID。
use mt_core::field::MAX_LINK_ITEMS;
use std::collections::BTreeSet;

const PREFIX: &str = "mtable:links:v1:";
// 解析预算与写入上限分开，避免一格的重复名称占满候选查询。
const MAX_INPUT_NAMES: usize = 10_000;
const INPUT_LIMIT: &str = "单格最多解析 10000 个关联名称";
// 旧版文件每格最多检查 528 个连续片段，另设总字节上限，防止长名称成倍占用内存。
const MAX_LEGACY_PARTS: usize = 32;
const MAX_LEGACY_BYTES: usize = 128 * 1024;
const LEGACY_LIMIT: &str = "旧版关联分段过多或过长，请核对后使用 mtable:links:v1: 名称数组";
const AMBIGUOUS: &str = "关联名称存在多种匹配方式，请核对后使用 mtable:links:v1: 名称数组";
const SEPARATORS: [char; 4] = [',', '，', '、', '|'];

pub(crate) fn encode(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [s] if !s.starts_with(PREFIX)
            && !s.contains(SEPARATORS)
            && s.trim() == *s
            && !s.is_empty() =>
        {
            s.to_string()
        }
        _ => format!("{PREFIX}{}", serde_json::json!(names)),
    }
}

/// 旧导出用逗号加空格连接名称。除了整格和用户输入的常规分隔符，
/// 还要独立判断旧分隔符，避免把「丙,丁, 乙」里客户「丙,丁」拆成两个客户。
pub(super) struct Names {
    forms: Vec<Vec<String>>,
    /// 第 i 行第 j 个名称对应旧文件中从第 i 段起的连续 j+1 段。
    spans: Vec<Vec<String>>,
}

impl Names {
    pub(super) fn parse(raw: &str, multiple: bool) -> Result<Self, String> {
        let mut forms = Vec::new();
        let mut spans = Vec::new();
        if let Some(json) = raw.strip_prefix(PREFIX) {
            let names = serde_json::from_str::<Vec<String>>(json)
                .map_err(|_| "关联名称列表格式无效".to_owned())?;
            if names.is_empty() || names.iter().any(|s| s.trim().is_empty()) {
                return Err("请填写关联记录名称".into());
            }
            if !multiple && names.len() > 1 {
                return Err("该字段只能关联一条记录".into());
            }
            if names.len() > MAX_INPUT_NAMES {
                return Err(INPUT_LIMIT.into());
            }
            forms.push(names);
        } else {
            forms.push(vec![raw.to_owned()]);
            if multiple && raw.contains(SEPARATORS) {
                let parts = raw.splitn(MAX_LEGACY_PARTS + 1, ", ").collect::<Vec<_>>();
                if parts.len() >= 3 {
                    if parts.len() > MAX_LEGACY_PARTS || raw.len() > MAX_LEGACY_BYTES {
                        return Err(LEGACY_LIMIT.into());
                    }
                    let mut bytes = 0;
                    for start in 0..parts.len() {
                        let mut names = Vec::new();
                        for end in start + 1..=parts.len() {
                            let name = parts[start..end].join(", ");
                            bytes += name.len();
                            if bytes > MAX_LEGACY_BYTES {
                                return Err(LEGACY_LIMIT.into());
                            }
                            names.push(name.trim().to_owned());
                        }
                        spans.push(names);
                    }
                }
                let old = parts
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect::<Vec<_>>();
                let split = raw
                    .split(SEPARATORS)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .take(MAX_INPUT_NAMES + 1)
                    .map(String::from)
                    .collect::<Vec<_>>();
                if split.len() > MAX_INPUT_NAMES {
                    return Err(INPUT_LIMIT.into());
                }
                if old.len() > 1 && old != split {
                    forms.push(old);
                }
                if !split.is_empty() && split != forms[0] {
                    forms.push(split);
                }
            }
        }
        Ok(Self { forms, spans })
    }

    pub(super) fn candidates(&self) -> BTreeSet<String> {
        self.forms
            .iter()
            .chain(&self.spans)
            .flatten()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect()
    }

    /// 只统计到达每个边界的路径数（最多 2），不枚举所有切法。
    /// 中途歧义的前缀未必能接上后缀，只有完整路径多解才需要人工核对。
    fn legacy_match(&self, exists: &impl Fn(&str) -> bool) -> Result<Option<Vec<&str>>, String> {
        let mut end = self.spans.len();
        if end == 0 {
            return Ok(None);
        }
        let mut ways = [0u8; MAX_LEGACY_PARTS + 1];
        let mut previous = [0usize; MAX_LEGACY_PARTS + 1];
        ways[0] = 1;
        for (start, spans) in self.spans.iter().enumerate() {
            if ways[start] == 0 {
                continue;
            }
            for (i, name) in spans.iter().enumerate() {
                if !name.is_empty() && exists(name) {
                    let next = start + i + 1;
                    ways[next] = (ways[next] + ways[start]).min(2);
                    previous[next] = start;
                }
            }
        }
        match ways[end] {
            0 => return Ok(None),
            1 => {}
            _ => return Err(AMBIGUOUS.into()),
        }
        let mut path = Vec::new();
        while end > 0 {
            let start = previous[end];
            path.push(self.spans[start][end - start - 1].as_str());
            end = start;
        }
        path.reverse();
        Ok(Some(path))
    }

    pub(super) fn choose(&self, exists: impl Fn(&str) -> bool) -> Result<Vec<&str>, String> {
        let mut selected = self.legacy_match(&exists)?;
        for form in &self.forms {
            if form.iter().all(|name| exists(name)) {
                if selected.as_ref().is_some_and(|names| names != form) {
                    return Err(AMBIGUOUS.into());
                }
                selected = Some(form.iter().map(String::as_str).collect());
            }
        }
        let mut names = selected.unwrap_or_else(|| {
            self.forms
                .last()
                .expect("至少有一种名称解释")
                .iter()
                .map(String::as_str)
                .collect()
        });
        // 先判定完整匹配是否唯一，再按首次出现的顺序去重、校验关联数。
        let mut seen = BTreeSet::new();
        names.retain(|name| seen.insert(*name));
        if names.len() > MAX_LINK_ITEMS {
            return Err(format!("最多关联 {MAX_LINK_ITEMS} 条记录"));
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_legacy_ambiguity() {
        for names in [
            vec!["甲"],
            vec!["甲", "乙"],
            vec!["甲, 乙"],
            vec!["丙,丁", "乙"],
            vec![
                "甲，乙",
                "甲、乙",
                "乙|丙",
                "甲\"乙",
                " 首尾 ",
                "mtable:links:v1:[]",
            ],
        ] {
            let encoded = encode(&names);
            let parsed = Names::parse(&encoded, true).unwrap();
            assert_eq!(parsed.choose(|_| true).unwrap(), names);
        }
        let legacy = Names::parse("甲, 乙", true).unwrap();
        assert!(legacy.choose(|_| true).is_err());
        assert_eq!(legacy.choose(|s| s == "甲, 乙").unwrap(), ["甲, 乙"]);
        assert_eq!(legacy.choose(|s| s != "甲, 乙").unwrap(), ["甲", "乙"]);
        assert!(
            Names::parse("丙,丁, 乙", true)
                .unwrap()
                .choose(|_| true)
                .is_err()
        );
        assert!(Names::parse("mtable:links:v1:invalid", true).is_err());
        assert!(Names::parse(&encode(&["甲", "乙"]), false).is_err());
    }

    #[test]
    fn link_limit_counts_distinct_names_after_matching() {
        let mut repeated = vec!["乙"; MAX_LINK_ITEMS + 1];
        repeated[1] = "甲";
        for raw in [encode(&repeated), repeated.join("|")] {
            let names = Names::parse(&raw, true).unwrap();
            assert_eq!(
                names.choose(|s| s == "甲" || s == "乙").unwrap(),
                ["乙", "甲"]
            );
        }
        let huge = vec!["甲"; MAX_INPUT_NAMES + 1];
        for raw in [encode(&huge), huge.join("|")] {
            assert_eq!(Names::parse(&raw, true).err().as_deref(), Some(INPUT_LIMIT));
        }
        let distinct: Vec<_> = (0..=MAX_LINK_ITEMS).map(|n| n.to_string()).collect();
        for raw in [
            format!("{PREFIX}{}", serde_json::json!(distinct)),
            distinct.join("|"),
        ] {
            let names = Names::parse(&raw, true).unwrap();
            assert_eq!(names.choose(|_| false).unwrap_err(), "最多关联 1000 条记录");
        }
    }

    #[test]
    fn old_links_require_a_unique_complete_partition() {
        let parsed = Names::parse("甲, 乙, 丙", true).unwrap();
        assert!(parsed.candidates().contains("甲, 乙"));
        assert!(parsed.candidates().contains("乙, 丙"));
        for existing in [
            vec!["甲", "乙", "丙", "甲, 乙"],
            vec!["甲, 乙", "丙", "甲", "乙, 丙"],
        ] {
            assert_eq!(
                parsed.choose(|s| existing.contains(&s)).unwrap_err(),
                AMBIGUOUS
            );
        }
        for only in [
            vec!["甲, 乙", "丙"],
            vec!["甲", "乙, 丙"],
            vec!["甲, 乙, 丙"],
            vec!["甲", "乙", "丙"],
        ] {
            assert_eq!(parsed.choose(|s| only.contains(&s)).unwrap(), only);
        }
        // 甲、乙 这个前缀有多解，但三段合在一起只有一种完整解。
        let names = ["甲", "乙", "甲, 乙", "乙, 丙"];
        assert_eq!(
            parsed.choose(|s| names.contains(&s)).unwrap(),
            ["甲", "乙, 丙"]
        );
        let many = vec!["甲"; MAX_LEGACY_PARTS + 1];
        assert!(Names::parse(&many.join(", "), true).is_err());
        assert!(Names::parse(&many.join("|"), true).is_ok());
        assert!(Names::parse(&many.join(", "), false).is_ok());
        assert!(Names::parse(&encode(&many), true).is_ok());
        assert!(Names::parse(&format!("甲, {}, 丙", "x".repeat(40_000)), true).is_err());
    }
}
