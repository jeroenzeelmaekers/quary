//! Queries on the accessibility tree a `--tree` render writes: find a node by key, role or text.

use std::path::Path;

use serde_json::Value;

/// A scene's accessibility tree.
pub struct Tree {
    root: Value,
}

/// One node of the tree: its role, its text (`name`), its key and its children.
pub type Node = Value;

impl Tree {
    pub fn read(path: &Path) -> Tree {
        let text = std::fs::read_to_string(path).expect("the tree was written");
        Tree::parse(&text)
    }

    pub fn parse(json: &str) -> Tree {
        let value: Value = serde_json::from_str(json).expect("the tree is JSON");
        Tree {
            root: value.get("accessibility").cloned().unwrap_or(value),
        }
    }

    /// Every node, depth first.
    pub fn nodes(&self) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut stack = vec![&self.root];
        while let Some(node) = stack.pop() {
            out.push(node);
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                stack.extend(children.iter().rev());
            }
        }
        out
    }

    fn find(&self, field: &str, wanted: &str) -> Option<&Node> {
        self.nodes()
            .into_iter()
            .find(|n| n.get(field).and_then(Value::as_str) == Some(wanted))
    }

    pub fn by_key(&self, key: &str) -> Option<&Node> {
        self.find("key", key)
    }

    pub fn by_role(&self, role: &str) -> Option<&Node> {
        self.find("role", role)
    }

    pub fn by_text(&self, text: &str) -> Option<&Node> {
        self.find("name", text)
    }

    /// The text of `node` and of everything under it, joined by spaces.
    pub fn text_within(&self, node: &Node) -> String {
        let sub = Tree { root: node.clone() };
        sub.nodes()
            .into_iter()
            .filter_map(|n| n.get("name").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TREE: &str = r#"{"accessibility": {"role": "window", "children": [
        {"role": "group", "key": "status", "children": [
            {"role": "label", "key": "message", "name": "480 rows"},
            {"role": "label", "name": "demo"}
        ]},
        {"role": "button", "key": "run", "name": "Run"}
    ]}}"#;

    #[test]
    fn nodes_are_found_by_key_role_and_text() {
        let tree = Tree::parse(TREE);
        assert_eq!(tree.by_key("run").and_then(|n| n["name"].as_str()), Some("Run"));
        assert_eq!(tree.by_role("label").and_then(|n| n["key"].as_str()), Some("message"));
        assert_eq!(tree.by_text("demo").and_then(|n| n["role"].as_str()), Some("label"));
        assert!(tree.by_key("missing").is_none());
    }

    #[test]
    fn the_text_within_a_node_joins_its_descendants() {
        let tree = Tree::parse(TREE);
        let status = tree.by_key("status").expect("the status node exists");
        assert_eq!(tree.text_within(status), "480 rows demo");
    }
}
