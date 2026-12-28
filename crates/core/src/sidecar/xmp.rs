//! Just enough XMP for violetear's fields: properties found by namespace URI in the top-level
//! `rdf:Description`s, whatever their prefix or form, and edits spliced into the original text,
//! so every byte violetear does not change stays as another tool wrote it.

use std::ops::Range;

use roxmltree::{Attribute, Document, Node};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// A property by its namespace URI, the prefix declared for it where the file binds none, and its
/// name.
#[derive(Clone, Copy)]
pub struct Prop(pub &'static str, pub &'static str, pub &'static str);

/// One value of a property: an array item with its `xml:lang`, or a simple property's text.
pub type Item = (Option<String>, String);

/// A value to write: a simple property's text, or an `rdf:Bag`, `rdf:Seq` or `rdf:Alt` of items.
#[derive(Clone)]
pub enum Value {
    Text(String),
    Array(&'static str, Vec<Item>),
}

impl Value {
    fn items(&self) -> Vec<Item> {
        match self {
            Value::Text(text) => vec![(None, text.clone())],
            Value::Array(_, items) => items.clone(),
        }
    }
}

/// Where a property is set: an attribute of its description, or an element in it.
#[derive(Clone, Copy)]
pub enum Found<'a, 'input> {
    Attr(Attribute<'a, 'input>),
    Elem(Node<'a, 'input>),
}

/// The values `found` holds: an array's items, or a simple property's text as one item.
pub fn items(found: Found) -> Vec<Item> {
    let elem = match found {
        Found::Attr(attr) => return vec![(None, attr.value().to_string())],
        Found::Elem(elem) => elem,
    };
    let array = elem.first_element_child().filter(|c| {
        c.tag_name().namespace() == Some(RDF)
            && ["Bag", "Seq", "Alt"].contains(&c.tag_name().name())
    });
    match array {
        Some(array) => array
            .children()
            .filter(|li| li.has_tag_name((RDF, "li")))
            .map(|li| {
                let lang = li.attribute((XML, "lang")).map(str::to_string);
                (lang, li.text().unwrap_or_default().to_string())
            })
            .collect(),
        None => vec![(None, elem.text().unwrap_or_default().to_string())],
    }
}

/// An XMP packet's top-level descriptions in the text they were parsed from, and the edits to
/// splice into it.
pub struct Xmp<'a, 'input> {
    text: &'input str,
    descs: Vec<Node<'a, 'input>>,
    /// Ranges of `text`, each with what replaces it.
    splices: Vec<(Range<usize>, String)>,
    /// What the first description gains: namespace declarations, attributes and elements.
    xmlns: String,
    attrs: String,
    children: String,
    /// The prefixes `xmlns` declares, each with its URI.
    declared: Vec<(String, &'static str)>,
}

impl<'a, 'input> Xmp<'a, 'input> {
    /// The packet of `doc`, wherever its `rdf:RDF` sits, or `None` for XML without one.
    pub fn new(doc: &'a Document<'input>) -> Option<Self> {
        let rdf = doc.descendants().find(|n| n.has_tag_name((RDF, "RDF")))?;
        Some(Xmp {
            text: doc.input_text(),
            descs: rdf
                .children()
                .filter(|n| n.has_tag_name((RDF, "Description")))
                .collect(),
            splices: Vec::new(),
            xmlns: String::new(),
            attrs: String::new(),
            children: String::new(),
            declared: Vec::new(),
        })
    }

    /// Whether the packet has a description to add properties to.
    pub fn has_description(&self) -> bool {
        !self.descs.is_empty()
    }

    /// The first place `p` is set, as an attribute or an element of a top-level description.
    pub fn find(&self, Prop(ns, _, name): Prop) -> Option<Found<'a, 'input>> {
        self.descs.iter().find_map(|desc| {
            let attr = desc
                .attributes()
                .find(|a| a.namespace() == Some(ns) && a.name() == name);
            attr.map(Found::Attr).or_else(|| {
                let elem = desc.children().find(|c| c.has_tag_name((ns, name)));
                elem.map(Found::Elem)
            })
        })
    }

    /// Remove every property of the namespace `ns` whose name starts with `start`, from every
    /// top-level description.
    pub fn remove_all(&mut self, ns: &str, start: &str) {
        let ours = |n: Option<&str>, name: &str| n == Some(ns) && name.starts_with(start);
        let found: Vec<Found> = (self.descs.iter())
            .flat_map(|desc| {
                let attrs = desc.attributes().filter(|a| ours(a.namespace(), a.name()));
                let elems = (desc.children())
                    .filter(|c| ours(c.tag_name().namespace(), c.tag_name().name()));
                attrs.map(Found::Attr).chain(elems.map(Found::Elem))
            })
            .collect();
        for found in found {
            self.remove(found);
        }
    }

    /// Set `p` to `value` where the file holds another, or remove it for `None`. A missing `p` is
    /// added only if `add`, since an alias is kept up to date but never introduced.
    ///
    /// Needs a description wherever it adds.
    pub fn set(&mut self, p: Prop, value: Option<Value>, add: bool) {
        match (self.find(p), value) {
            (None, Some(value)) if add => self.add(p, &value),
            (Some(found), None) => self.remove(found),
            (Some(found), Some(value)) if items(found) != value.items() => match (found, &value) {
                (Found::Attr(attr), Value::Text(text)) => {
                    self.splices.push((attr.range_value(), escape(text)));
                }
                (Found::Elem(elem), _) => {
                    let indent = indent(self.text, elem.range().start);
                    let rdf = elem.lookup_prefix(RDF).unwrap_or("rdf");
                    let element = render(qname(self.text, elem), rdf, &value, indent, self.nl());
                    self.splices.push((elem.range(), element));
                }
                // An array set as an attribute, which XMP does not allow, moves into an element.
                (Found::Attr(_), Value::Array(..)) => {
                    self.remove(found);
                    self.add(p, &value);
                }
            },
            _ => {}
        }
    }

    /// The text with every edit spliced in, or `None` where that changes nothing.
    pub fn finish(mut self) -> Option<String> {
        if let Some(&desc) = self.descs.first() {
            self.close(desc);
        }
        self.splices.sort_by_key(|(range, _)| range.start);
        let mut out = String::with_capacity(self.text.len() + 1024);
        let mut at = 0;
        for (range, with) in &self.splices {
            debug_assert!(at <= range.start, "overlapping splices");
            out.push_str(&self.text[at..range.start]);
            out.push_str(with);
            at = range.end;
        }
        out.push_str(&self.text[at..]);
        (out != self.text).then_some(out)
    }

    /// Splice what the first description gains into it: its new attributes after its last one,
    /// and its new elements after its last child, opening it if it closes itself.
    fn close(&mut self, desc: Node) {
        let range = desc.range();
        let qname = qname(self.text, desc);
        let attrs = std::mem::take(&mut self.xmlns) + &self.attrs;
        if !attrs.is_empty() {
            let at = desc
                .attributes()
                .next_back()
                .map_or(range.start + 1 + qname.len(), |a| a.range().end);
            self.splices.push((at..at, attrs));
        }
        if self.children.is_empty() {
            return;
        }
        let children = std::mem::take(&mut self.children);
        let element = &self.text[range.clone()];
        if element.ends_with("/>") {
            let nl = self.nl();
            let indent = indent(self.text, range.start);
            let open = format!(">{children}{nl}{indent}</{qname}>");
            self.splices.push((range.end - 2..range.end, open));
        } else {
            // Its end tag is the last `</` in it, and what goes in follows the last child.
            let end_tag = range.start + element.rfind("</").unwrap_or(element.len());
            let at = self.text[..end_tag].trim_end().len();
            self.splices.push((at..at, children));
        }
    }

    /// Add `p` to the first description, an attribute for text and an element for an array.
    fn add(&mut self, p: Prop, value: &Value) {
        let qname = format!("{}:{}", self.prefix(p), p.2);
        let (nl, indent) = (self.nl(), self.child_indent());
        match value {
            Value::Text(text) => {
                self.attrs += &format!("{nl}{indent}{qname}=\"{}\"", escape(text));
            }
            Value::Array(..) => {
                let rdf = self.descs[0].lookup_prefix(RDF).unwrap_or("rdf");
                let element = render(&qname, rdf, value, &indent, nl);
                self.children += &format!("{nl}{indent}{element}");
            }
        }
    }

    /// Remove `found` with the line break and indent before it.
    fn remove(&mut self, found: Found) {
        let range = match found {
            Found::Attr(attr) => attr.range(),
            Found::Elem(elem) => elem.range(),
        };
        let start = self.text[..range.start].trim_end().len();
        self.splices.push((start..range.end, String::new()));
    }

    /// The prefix `p`'s namespace has in the first description, declaring one where none is bound,
    /// its usual one unless the file binds that to another URI.
    fn prefix(&mut self, Prop(ns, usual, _): Prop) -> String {
        let desc = self.descs[0];
        if let Some(bound) = desc.lookup_prefix(ns).filter(|p| !p.is_empty()) {
            return bound.to_string();
        }
        if let Some((declared, _)) = self.declared.iter().find(|(_, uri)| *uri == ns) {
            return declared.clone();
        }
        let taken = |p: &str| {
            desc.lookup_namespace_uri(Some(p)).is_some()
                || self.declared.iter().any(|(d, _)| d == p)
        };
        let prefix = (0..)
            .map(|n| match n {
                0 => usual.to_string(),
                n => format!("{usual}{n}"),
            })
            .find(|p| !taken(p))
            .unwrap_or_default();
        let (nl, indent) = (self.nl(), self.child_indent());
        self.xmlns += &format!("{nl}{indent}xmlns:{prefix}=\"{ns}\"");
        self.declared.push((prefix.clone(), ns));
        prefix
    }

    /// The file's line break, so a CRLF file stays one.
    fn nl(&self) -> &'static str {
        if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        }
    }

    /// The indent of what the first description holds, one space past its own, as Exiv2 writes.
    fn child_indent(&self) -> String {
        format!("{} ", indent(self.text, self.descs[0].range().start))
    }
}

/// The text of `doc`, whose `rdf:RDF` holds no top-level description, with an empty one added to
/// it under the file's own prefix, so a write has a description to go into.
pub fn described(doc: &Document) -> Option<String> {
    let rdf = doc.descendants().find(|n| n.has_tag_name((RDF, "RDF")))?;
    let text = doc.input_text();
    let (range, qname) = (rdf.range(), qname(text, rdf));
    let prefix = qname.strip_suffix("RDF").unwrap_or_default();
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let indent = indent(text, range.start);
    let desc = format!("{nl}{indent} <{prefix}Description {prefix}about=\"\"/>");
    let element = &text[range.clone()];
    let (at, with) = match element.ends_with("/>") {
        true => (
            range.end - 2..range.end,
            format!(">{desc}{nl}{indent}</{qname}>"),
        ),
        // After what it holds, before its end tag, the last `</` in it.
        false => {
            let end_tag = range.start + element.rfind("</").unwrap_or(element.len());
            let at = text[..end_tag].trim_end().len();
            (at..at, desc)
        }
    };
    Some(format!("{}{with}{}", &text[..at.start], &text[at.end..]))
}

/// `value` as the element `qname`, its later lines indented from `indent` as Exiv2 writes them.
fn render(qname: &str, rdf: &str, value: &Value, indent: &str, nl: &str) -> String {
    let Value::Array(kind, items) = value else {
        return format!("<{qname}>{}</{qname}>", escape(&value.items()[0].1));
    };
    let mut out = format!("<{qname}>{nl}{indent} <{rdf}:{kind}>{nl}");
    for (lang, text) in items {
        let lang = lang
            .as_ref()
            .map_or(String::new(), |l| format!(" xml:lang=\"{}\"", escape(l)));
        out += &format!("{indent}  <{rdf}:li{lang}>{}</{rdf}:li>{nl}", escape(text));
    }
    out + &format!("{indent} </{rdf}:{kind}>{nl}{indent}</{qname}>")
}

/// The qualified name `elem` is written with.
fn qname<'t>(text: &'t str, elem: Node) -> &'t str {
    let name = &text[elem.range().start + 1..];
    let end = name
        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .unwrap_or(name.len());
    &name[..end]
}

/// The whitespace before `at` on its line, or nothing where other text precedes it there.
fn indent(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |n| n + 1)..at];
    if line.trim().is_empty() { line } else { "" }
}

/// `text` escaped for an attribute value in either quotes, or for an element's text.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
