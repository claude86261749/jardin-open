//! A small DOM for reading answer turns: a lenient tree built as the Python server built it
//! (its `_Builder` on `html.parser`), and a few ways to look around in it.
//!
//! The tree builder is deliberately not an HTML5 one: an HTML5 tree builder moves elements out
//! of tables (AI Studio puts `<ms-cmark-node>` between `<table>` and `<tr>`) and closes `<p>`
//! at block elements, and the readers were written against this simpler tree:
//!
//! - every start tag opens an element, except the void ones (`br`, `img`, ...) and those
//!   written `<tag/>`, which stay empty;
//! - an end tag closes the nearest open element of that name and everything inside it; one
//!   with no open element of its name is ignored;
//! - whatever is still open at the end is closed there.
//!
//! The nodes live in one arena in document order. Since an element's descendants are created
//! after it and before anything that follows it, they are the nodes right after it: walking a
//! subtree is a slice, never a recursion, however deep the page nests.

mod entities;
pub(crate) mod select;
mod tokenizer;
mod unescape;

pub(crate) use select::Selector;

/// Elements that never have content.
const VOID: [&str; 13] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

#[derive(Debug)]
enum Kind {
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
        classes: Vec<String>,
    },
    Text(String),
}

#[derive(Debug)]
struct NodeData {
    kind: Kind,
    parent: Option<usize>,
    children: Vec<usize>,
    /// One past the last node of its subtree.
    end: usize,
}

/// A parsed turn.
#[derive(Debug)]
pub(crate) struct Doc {
    nodes: Vec<NodeData>,
}

/// One child of an element.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Child<'d> {
    Element(Node<'d>),
    Text(&'d str),
}

/// An element of a [`Doc`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node<'d> {
    doc: &'d Doc,
    id: usize,
}

impl PartialEq for Node<'_> {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self.doc, other.doc) && self.id == other.id
    }
}

impl Eq for Node<'_> {}

/// Parses one turn's HTML.
pub(crate) fn parse(html: &str) -> Doc {
    let mut b = Builder {
        nodes: vec![NodeData {
            kind: Kind::Element {
                tag: "#root".into(),
                attrs: Vec::new(),
                classes: Vec::new(),
            },
            parent: None,
            children: Vec::new(),
            end: 0,
        }],
        cur: 0,
    };
    tokenizer::tokenize(html, &mut b);
    let mut nodes = b.nodes;
    // Subtree ends, children before parents.
    for i in (0..nodes.len()).rev() {
        nodes[i].end = nodes[i].children.last().map_or(i + 1, |&c| nodes[c].end);
    }
    Doc { nodes }
}

impl Doc {
    /// The turn: the first element of the HTML (anything after it is not part of it), or an
    /// empty root when there is none.
    pub(crate) fn root(&self) -> Node<'_> {
        let first = self.nodes[0]
            .children
            .iter()
            .copied()
            .find(|&c| matches!(self.nodes[c].kind, Kind::Element { .. }));
        Node {
            doc: self,
            id: first.unwrap_or(0),
        }
    }
}

struct Builder {
    nodes: Vec<NodeData>,
    cur: usize,
}

impl Builder {
    fn push(&mut self, kind: Kind) -> usize {
        let id = self.nodes.len();
        self.nodes.push(NodeData {
            kind,
            parent: Some(self.cur),
            children: Vec::new(),
            end: 0,
        });
        self.nodes[self.cur].children.push(id);
        id
    }
}

impl tokenizer::Sink for Builder {
    fn start(&mut self, tag: String, attrs: Vec<(String, Option<String>)>, self_closing: bool) {
        // A later attribute of the same name wins, in the place of the first.
        let mut kept: Vec<(String, String)> = Vec::with_capacity(attrs.len());
        for (k, v) in attrs {
            let v = v.unwrap_or_default();
            match kept.iter_mut().find(|(n, _)| *n == k) {
                Some(slot) => slot.1 = v,
                None => kept.push((k, v)),
            }
        }
        let classes = kept
            .iter()
            .find(|(k, _)| k == "class")
            .map(|(_, v)| crate::py::split_words(v).map(String::from).collect())
            .unwrap_or_default();
        let open = !self_closing && !VOID.contains(&tag.as_str());
        let id = self.push(Kind::Element {
            tag,
            attrs: kept,
            classes,
        });
        if open {
            self.cur = id;
        }
    }

    fn end(&mut self, tag: String) {
        let mut n = self.cur;
        while n != 0 {
            if matches!(&self.nodes[n].kind, Kind::Element { tag: t, .. } if *t == tag) {
                self.cur = self.nodes[n].parent.unwrap_or(0);
                return;
            }
            n = self.nodes[n].parent.unwrap_or(0);
        }
    }

    fn text(&mut self, text: String) {
        self.push(Kind::Text(text));
    }
}

impl<'d> Node<'d> {
    fn data(&self) -> &'d NodeData {
        &self.doc.nodes[self.id]
    }

    fn element(doc: &'d Doc, id: usize) -> Option<Node<'d>> {
        matches!(doc.nodes[id].kind, Kind::Element { .. }).then_some(Node { doc, id })
    }

    /// The tag name, lowercase.
    pub(crate) fn tag(&self) -> &'d str {
        match &self.data().kind {
            Kind::Element { tag, .. } => tag,
            Kind::Text(_) => "",
        }
    }

    /// An attribute's value ("" for one without a value).
    pub(crate) fn attr(&self, name: &str) -> Option<&'d str> {
        match &self.data().kind {
            Kind::Element { attrs, .. } => attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str()),
            Kind::Text(_) => None,
        }
    }

    /// The words of the class attribute.
    pub(crate) fn classes(&self) -> &'d [String] {
        match &self.data().kind {
            Kind::Element { classes, .. } => classes,
            Kind::Text(_) => &[],
        }
    }

    pub(crate) fn has_class(&self, class: &str) -> bool {
        self.classes().iter().any(|c| c == class)
    }

    /// The children, text and elements, in order.
    pub(crate) fn children(&self) -> impl Iterator<Item = Child<'d>> + 'd {
        let doc = self.doc;
        self.data()
            .children
            .iter()
            .map(move |&c| match &doc.nodes[c].kind {
                Kind::Text(t) => Child::Text(t),
                Kind::Element { .. } => Child::Element(Node { doc, id: c }),
            })
    }

    /// Whether it has an element among its children.
    pub(crate) fn has_element_child(&self) -> bool {
        self.children().any(|c| matches!(c, Child::Element(_)))
    }

    /// Every element below this one, in document order.
    pub(crate) fn elements(&self) -> impl Iterator<Item = Node<'d>> + 'd {
        let doc = self.doc;
        (self.id + 1..self.data().end).filter_map(move |i| Node::element(doc, i))
    }

    /// All the text below this one, joined.
    pub(crate) fn text(&self) -> String {
        let doc = self.doc;
        (self.id + 1..self.data().end)
            .filter_map(|i| match &doc.nodes[i].kind {
                Kind::Text(t) => Some(t.as_str()),
                Kind::Element { .. } => None,
            })
            .collect()
    }

    /// The elements above this one, nearest first, up to (not including) `stop`, or to the top
    /// (the document's own root included) when `stop` is None or not above it.
    pub(crate) fn ancestors(&self, stop: Option<Node<'d>>) -> impl Iterator<Item = Node<'d>> + 'd {
        let doc = self.doc;
        let stop = stop.map(|s| s.id);
        std::iter::successors(self.data().parent, move |&p| doc.nodes[p].parent)
            .take_while(move |&p| Some(p) != stop)
            .map(move |id| Node { doc, id })
    }

    /// Whether the selector matches this element.
    pub(crate) fn matches(&self, sel: &Selector) -> bool {
        sel.matches(*self)
    }

    /// The elements below that match.
    pub(crate) fn find_all(&self, sel: &Selector) -> Vec<Node<'d>> {
        self.elements().filter(|e| sel.matches(*e)).collect()
    }

    /// The first element below that matches.
    pub(crate) fn find(&self, sel: &Selector) -> Option<Node<'d>> {
        self.elements().find(|e| sel.matches(*e))
    }

    /// The first element below for which `test` holds.
    pub(crate) fn find_by(&self, test: impl Fn(Node<'d>) -> bool) -> Option<Node<'d>> {
        self.elements().find(|e| test(*e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lenient_tree() {
        let doc = parse(
            "<table><ms-cmark-node><tr><td>a<br>b</td></tr></ms-cmark-node></table><p>after</p>",
        );
        let root = doc.root();
        assert_eq!(root.tag(), "table");
        let tags: Vec<&str> = root.elements().map(|e| e.tag()).collect();
        assert_eq!(tags, ["ms-cmark-node", "tr", "td", "br"]);
        assert_eq!(root.text(), "ab");
    }

    #[test]
    fn end_tags_close_the_nearest_open_one() {
        let doc = parse("<div><p><b>x</p>y</span></div>");
        let root = doc.root();
        let p = root.elements().find(|e| e.tag() == "p").unwrap();
        assert_eq!(p.text(), "x");
        assert_eq!(root.children().count(), 2); // <p> and "y"
        let b = root.elements().find(|e| e.tag() == "b").unwrap();
        assert_eq!(
            b.ancestors(None).map(|a| a.tag()).collect::<Vec<_>>(),
            ["p", "div", "#root"]
        );
        assert_eq!(b.ancestors(Some(root)).count(), 1);
    }

    #[test]
    fn self_closing_and_attributes() {
        let doc = parse(r#"<div class="a  b" id=1 id=2><span/>t</div>"#);
        let root = doc.root();
        assert_eq!(root.classes(), ["a", "b"]);
        assert_eq!(root.attr("id"), Some("2"));
        let span = root.elements().next().unwrap();
        assert_eq!(span.text(), "");
        assert_eq!(root.text(), "t");
    }
}
