//! Bounded DOT subset for exported directed pipelines. Attribute values are inert.
use super::{Graph, SIMPLE};
use std::collections::{BTreeSet, HashMap, VecDeque};

struct Parser<'a> {
    rest: &'a str,
    ids: HashMap<String, usize>,
    graph: Graph,
    depth: usize,
}

impl Graph {
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        if text.len() > 4_000_000 {
            return Err("DOT file exceeds 4 MB");
        }
        let mut p = Parser { rest: text, ids: HashMap::new(), graph: Graph::default(), depth: 0 };
        p.eat("strict");
        if !p.eat("digraph") {
            return Err(SIMPLE);
        }
        if !p.trim().starts_with('{') {
            p.word()?;
        }
        p.group()?;
        if !p.trim().is_empty() || p.graph.names.is_empty() {
            return Err(SIMPLE);
        }
        let mut graph = p.graph;
        let size = graph.names.len();
        let mut incoming = vec![0; size];
        let mut next = vec![Vec::new(); size];
        for &(src, dst) in &graph.edges {
            incoming[dst] += 1;
            next[src].push(dst);
        }
        let mut queue = (0..size).filter(|&i| incoming[i] == 0).collect::<VecDeque<_>>();
        graph.levels = vec![0; size];
        let mut seen = 0;
        while let Some(a) = queue.pop_front() {
            seen += 1;
            for &b in &next[a] {
                graph.levels[b] = graph.levels[b].max(graph.levels[a] + 1);
                incoming[b] -= 1;
                if incoming[b] == 0 {
                    queue.push_back(b);
                }
            }
        }
        if seen != size {
            return Err("Pipeline preview requires an acyclic graph");
        }
        Ok(graph)
    }
}

impl Parser<'_> {
    fn trim(&mut self) -> &str {
        loop {
            self.rest = self.rest.trim_start();
            if self.rest.starts_with('#') || self.rest.starts_with("//") {
                self.rest = self.rest.split_once('\n').map_or("", |(_, s)| s);
            } else if self.rest.starts_with("/*")
                && let Some((_, tail)) = self.rest.split_once("*/")
            {
                self.rest = tail;
            } else {
                return self.rest;
            }
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        self.trim();
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            true
        } else {
            false
        }
    }

    fn word(&mut self) -> Result<String, &'static str> {
        if self.eat("\"") {
            let mut out = String::new();
            let mut chars = self.rest.chars();
            while let Some(c) = chars.next() {
                if c == '"' {
                    self.rest = chars.as_str();
                    return Ok(out);
                }
                if out.len() >= 1024 || c.is_control() {
                    return Err(SIMPLE);
                }
                if c == '\\' {
                    let esc = chars.next().ok_or(SIMPLE)?;
                    out.push(if matches!(esc, 'l' | 'n' | 'r') { ' ' } else { esc });
                } else {
                    out.push(c);
                }
            }
            return Err(SIMPLE);
        }
        let end = self
            .rest
            .char_indices()
            .find(|&(i, c)| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-')) || self.rest[i..].starts_with("->"))
            .map_or(self.rest.len(), |(i, _)| i);
        if end == 0 || end > 256 {
            return Err(SIMPLE);
        }
        let (s, tail) = self.rest.split_at(end);
        self.rest = tail;
        Ok(s.to_owned())
    }

    fn attributes(&mut self) -> Result<Option<String>, &'static str> {
        let mut label = None;
        while self.eat("[") {
            while !self.eat("]") {
                let key = self.word()?;
                if !self.eat("=") {
                    return Err(SIMPLE);
                }
                let value = self.word()?;
                match key.as_str() {
                    "label" if !value.is_empty() => label = Some(value),
                    "image" | "href" | "URL" | "shapefile" => return Err(SIMPLE),
                    _ => {}
                }
                self.eat(",");
                self.eat(";");
            }
        }
        Ok(label)
    }

    fn node(&mut self, name: String) -> Result<usize, &'static str> {
        if name.is_empty() {
            return Err(SIMPLE);
        }
        if let Some(&id) = self.ids.get(&name) {
            return Ok(id);
        }
        let id = self.graph.names.len();
        if id >= 3000 {
            return Err("Preview supports up to 3,000 nodes");
        }
        self.ids.insert(name.clone(), id);
        self.graph.names.push(name);
        Ok(id)
    }

    fn endpoint(&mut self) -> Result<BTreeSet<usize>, &'static str> {
        if self.trim().starts_with('{') {
            return self.group();
        }
        let name = self.word()?;
        if name == "subgraph" {
            if !self.trim().starts_with('{') {
                self.word()?;
            }
            return self.group();
        }
        if self.eat("=") {
            self.word()?;
            return Ok(BTreeSet::new());
        }
        if matches!(name.as_str(), "graph" | "node" | "edge") && self.trim().starts_with('[') {
            self.attributes()?;
            return Ok(BTreeSet::new());
        }
        Ok(BTreeSet::from([self.node(name)?]))
    }

    fn group(&mut self) -> Result<BTreeSet<usize>, &'static str> {
        if !self.eat("{") {
            return Err(SIMPLE);
        }
        self.depth += 1;
        if self.depth > 32 {
            return Err("DOT nesting exceeds 32 levels");
        }
        let mut all = BTreeSet::new();
        while !self.eat("}") {
            if self.eat(";") || self.eat(",") {
                continue;
            }
            let mut left = self.endpoint()?;
            all.extend(left.iter().copied());
            let mut edge = false;
            while self.eat("->") {
                edge = true;
                let right = self.endpoint()?;
                if left.is_empty() || right.is_empty() {
                    return Err(SIMPLE);
                }
                if self.graph.edges.len() + left.len() * right.len() > 10000 {
                    return Err("Preview supports up to 10,000 edges");
                }
                for &src in &left {
                    for &dst in &right {
                        self.graph.edges.push((src, dst));
                    }
                }
                all.extend(right.iter().copied());
                left = right;
            }
            if let Some(label) = self.attributes()?
                && !edge
                && left.len() == 1
            {
                self.graph.names[*left.first().unwrap()] = label;
            }
        }
        self.depth -= 1;
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exported_labels_styles_and_groups_keep_the_direction() {
        let g = Graph::parse(
            r#"digraph "pipeline" {
            rankdir=TB; v0 [shape=point,label="",fixedsize=true,width=0.1];
            v1 [label="Count"]; v0 -> v1 [label="data"];
            v1 [label="Count"]; v2 [shape=point]; v1 -> v2;
        }"#,
        )
        .unwrap();
        assert_eq!(g.names, ["v0", "Count", "v2"]);
        assert_eq!(g.edges, [(0, 1), (1, 2)]);
        let g = Graph::parse("strict digraph { subgraph cluster {a;b} -> {x;y}; }").unwrap();
        assert_eq!(g.edges.len(), 4);
        assert!(Graph::parse(&format!("digraph {}a{}", "{".repeat(33), "}".repeat(33))).is_err());
    }
    #[test]
    fn large_reverse_order_is_linear_and_bounded() {
        let nodes = (0..3000).rev().map(|n| n.to_string()).collect::<Vec<_>>().join("->");
        let g = Graph::parse(&format!("digraph {{ {nodes} }}")).unwrap();
        assert_eq!(g.levels[2999], 2999);
        assert!(Graph::parse(&format!("digraph {{ {nodes}->3000 }}")).is_err());
    }
}
