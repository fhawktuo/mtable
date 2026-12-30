//! 自动化画布。每个节点有一个输入，输出可以连接多个节点。
use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{AppError, field::invalid};

pub const TRIGGER_NODE: &str = "__trigger";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodePosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowEdge {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowGraph {
    pub positions: BTreeMap<String, NodePosition>,
    pub edges: Vec<FlowEdge>,
}

impl FlowGraph {
    /// 连线决定执行顺序和数据节点的输入。保留同级节点原有顺序。
    pub fn compile(&self, steps: &[Value]) -> Result<Vec<Value>, AppError> {
        let mut nodes = HashMap::new();
        for step in steps {
            let key = step["key"]
                .as_str()
                .filter(|k| *k != TRIGGER_NODE)
                .ok_or_else(|| invalid("graph", "节点键无效"))?;
            if nodes.insert(key, step).is_some() {
                return Err(invalid("graph", "节点键重复"));
            }
        }
        if self.positions.len() != nodes.len() + 1
            || !self.positions.contains_key(TRIGGER_NODE)
            || nodes.keys().any(|k| !self.positions.contains_key(*k))
            || self.positions.values().any(|p| {
                !p.x.is_finite()
                    || !p.y.is_finite()
                    || p.x.abs() > 100_000.0
                    || p.y.abs() > 100_000.0
            })
        {
            return Err(invalid("graph.positions", "画布节点位置无效"));
        }
        let mut parents = HashMap::new();
        for edge in &self.edges {
            if !nodes.contains_key(edge.target.as_str())
                || (edge.source != TRIGGER_NODE && !nodes.contains_key(edge.source.as_str()))
                || edge.source == edge.target
                || parents
                    .insert(edge.target.as_str(), edge.source.as_str())
                    .is_some()
            {
                return Err(invalid("graph.edges", "连线无效，每个节点只能有一个输入"));
            }
        }
        if parents.len() != nodes.len() {
            return Err(invalid("graph.edges", "请将所有节点连接到触发器"));
        }
        let mut done = HashSet::from([TRIGGER_NODE]);
        let mut ordered = Vec::with_capacity(steps.len());
        while ordered.len() < steps.len() {
            let Some(step) = steps.iter().find(|step| {
                let key = step["key"].as_str().expect("已检查节点键");
                !done.contains(key) && done.contains(parents[key])
            }) else {
                return Err(invalid("graph.edges", "连线存在循环，请检查节点"));
            };
            let key = step["key"].as_str().expect("已检查节点键");
            let parent = parents[key];
            let mut step = step.clone();
            if matches!(
                step["type"].as_str(),
                Some(
                    "process_data"
                        | "filter_data"
                        | "drop_columns"
                        | "join_data"
                        | "deduplicate"
                        | "import_records"
                )
            ) {
                if parent != TRIGGER_NODE
                    && !matches!(
                        nodes[parent]["type"].as_str(),
                        Some(
                            "process_data"
                                | "filter_data"
                                | "drop_columns"
                                | "join_data"
                                | "deduplicate"
                                | "import_records"
                                | "find_records"
                        )
                    )
                {
                    return Err(invalid(
                        "graph.edges",
                        "数据节点须连接触发器、查询、处理或导入节点",
                    ));
                }
                let config = step["config"]
                    .as_object_mut()
                    .ok_or_else(|| invalid("graph", "节点配置无效"))?;
                config.insert(
                    "input".into(),
                    Value::String(if parent == TRIGGER_NODE {
                        "{{trigger.rows}}".into()
                    } else {
                        format!("{{{{steps.{parent}.rows}}}}")
                    }),
                );
            }
            ordered.push(step);
            done.insert(key);
        }
        Ok(ordered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn connections_order_steps_and_set_inputs() {
        let graph: FlowGraph = serde_json::from_value(json!({
            "positions":{"__trigger":{"x":0,"y":0},"a":{"x":1,"y":0},"b":{"x":2,"y":0}},
            "edges":[{"source":"__trigger","target":"a"},{"source":"a","target":"b"}]
        }))
        .unwrap();
        let steps = vec![
            json!({"key":"b","type":"import_records","config":{"input":"ignored"}}),
            json!({"key":"a","type":"process_data","config":{"input":"ignored"}}),
        ];
        let ordered = graph.compile(&steps).unwrap();
        assert_eq!(ordered[0]["key"], "a");
        assert_eq!(ordered[0]["config"]["input"], "{{trigger.rows}}");
        assert_eq!(ordered[1]["config"]["input"], "{{steps.a.rows}}");
    }

    #[test]
    fn rejects_cycles_disconnected_and_multiple_inputs() {
        let steps = vec![json!({"key":"a"}), json!({"key":"b"})];
        let mut graph: FlowGraph = serde_json::from_value(json!({
            "positions":{"__trigger":{"x":0,"y":0},"a":{"x":1,"y":0},"b":{"x":2,"y":0}},
            "edges":[{"source":"a","target":"b"},{"source":"b","target":"a"}]
        }))
        .unwrap();
        assert!(graph.compile(&steps).is_err());
        graph.edges.pop();
        assert!(graph.compile(&steps).is_err());
        graph.edges.push(FlowEdge {
            source: TRIGGER_NODE.into(),
            target: "b".into(),
        });
        assert!(graph.compile(&steps).is_err());
    }
}
