//! Parser e escritor de VDF em texto (KeyValues da Valve).
//!
//! Segue o leitor do app original: BOM ignorado, aspas com escapes
//! (`\n`, `\t`, `\\`, `\"`; qualquer outro `\x` fica como está), chaves sem
//! aspas, `//` até o fim da linha, condicionais `[$X]` e profundidade máxima 256.
//! Chaves repetidas são mantidas, na ordem do arquivo.

use std::ops::Range;

pub const DEFAULT_MAX_DEPTH: usize = 256;

const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VdfError {
    #[error("linha {line}: string sem aspas de fechamento")]
    UnterminatedString { line: usize },
    #[error("linha {line}: condicional sem `]`")]
    UnterminatedConditional { line: usize },
    #[error("linha {line}: `{{` sem chave antes")]
    UnexpectedOpen { line: usize },
    #[error("linha {line}: `}}` sem bloco aberto")]
    UnexpectedClose { line: usize },
    #[error("linha {line}: a chave {key:?} não tem valor")]
    MissingValue { line: usize, key: String },
    #[error("linha {line}: o bloco aberto aqui nunca é fechado")]
    UnclosedBlock { line: usize },
    #[error("linha {line}: profundidade máxima de {max} excedida")]
    TooDeep { line: usize, max: usize },
    #[error("linha {line}: condicional sem entrada para anexar")]
    StrayConditional { line: usize },
    #[error("profundidade máxima de {max} excedida ao escrever")]
    WriteTooDeep { max: usize },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Document {
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub value: Value,
    pub condition: Option<Condition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Block(Vec<Entry>),
}

/// Condicional `[$X]` (texto sem os colchetes) e de que lado do valor ela estava.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    pub text: String,
    pub after_value: bool,
}

impl Entry {
    pub fn string(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: Value::Str(value.into()),
            condition: None,
        }
    }

    pub fn block(key: impl Into<String>, entries: Vec<Entry>) -> Self {
        Self {
            key: key.into(),
            value: Value::Block(entries),
            condition: None,
        }
    }
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            Value::Block(_) => None,
        }
    }

    pub fn as_block(&self) -> Option<&[Entry]> {
        match self {
            Value::Str(_) => None,
            Value::Block(entries) => Some(entries),
        }
    }
}

impl Document {
    pub fn get(&self, key: &str) -> Option<&Value> {
        find(&self.entries, key).map(|e| &e.value)
    }

    /// Desce por blocos; sem diferenciar maiúsculas (o Steam já gravou `Valve` e `valve`).
    pub fn get_path(&self, path: &[&str]) -> Option<&Value> {
        let (first, rest) = path.split_first()?;
        let mut value = self.get(first)?;
        for key in rest {
            value = find(value.as_block()?, key).map(|e| &e.value)?;
        }
        Some(value)
    }

    pub fn get_str(&self, path: &[&str]) -> Option<&str> {
        self.get_path(path)?.as_str()
    }
}

/// Mesma regra do app original: chave exata (a última repetida vence); senão a
/// primeira que casa sem diferenciar maiúsculas, também com a última repetição.
pub fn find<'a>(entries: &'a [Entry], key: &str) -> Option<&'a Entry> {
    find_index(entries.iter().map(|e| e.key.as_str()), key).and_then(|i| entries.get(i))
}

fn find_index<'a>(keys: impl Iterator<Item = &'a str> + Clone, key: &str) -> Option<usize> {
    let last_exact = |wanted: &str| {
        keys.clone()
            .enumerate()
            .filter(|(_, k)| *k == wanted)
            .map(|(i, _)| i)
            .last()
    };
    if let Some(i) = last_exact(key) {
        return Some(i);
    }
    let lower = key.to_lowercase();
    let first = keys.clone().find(|k| k.to_lowercase() == lower)?;
    last_exact(first)
}

pub fn parse(src: &str) -> Result<Document, VdfError> {
    parse_bytes(src.as_bytes())
}

/// Aceita bytes que não são UTF-8 (viram U+FFFD nas strings lidas).
pub fn parse_bytes(src: &[u8]) -> Result<Document, VdfError> {
    parse_with_max_depth(src, DEFAULT_MAX_DEPTH)
}

pub fn parse_with_max_depth(src: &[u8], max_depth: usize) -> Result<Document, VdfError> {
    let nodes = parse_nodes(src, max_depth)?;
    Ok(Document {
        entries: nodes.into_iter().map(Entry::from).collect(),
    })
}

/// Formato do Steam: tabs, LF, `"chave"\t\t"valor"`.
pub fn to_string(doc: &Document) -> Result<String, VdfError> {
    let mut out = String::new();
    write_entries(&mut out, &doc.entries, 0)?;
    Ok(out)
}

fn write_entries(out: &mut String, entries: &[Entry], depth: usize) -> Result<(), VdfError> {
    if depth > DEFAULT_MAX_DEPTH {
        return Err(VdfError::WriteTooDeep {
            max: DEFAULT_MAX_DEPTH,
        });
    }
    let indent = "\t".repeat(depth);
    for entry in entries {
        let before = entry
            .condition
            .as_ref()
            .filter(|c| !c.after_value)
            .map(|c| format!(" [{}]", c.text))
            .unwrap_or_default();
        let after = entry
            .condition
            .as_ref()
            .filter(|c| c.after_value)
            .map(|c| format!(" [{}]", c.text))
            .unwrap_or_default();
        let key = quote(&entry.key);
        match &entry.value {
            Value::Str(value) => {
                out.push_str(&format!(
                    "{indent}{key}{before}\t\t{}{after}\n",
                    quote(value)
                ));
            }
            Value::Block(children) => {
                out.push_str(&format!("{indent}{key}{before}\n{indent}{{\n"));
                write_entries(out, children, depth + 1)?;
                out.push_str(&format!("{indent}}}{after}\n"));
            }
        }
    }
    Ok(())
}

/// Aspas com escape de `\`, `"`, LF e TAB.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Árvore com posições: serve ao parser público e à edição cirúrgica.
// ---------------------------------------------------------------------------

struct Node {
    key: String,
    key_start: usize,
    condition: Option<Condition>,
    value: NodeValue,
}

enum NodeValue {
    Str {
        text: String,
        span: Range<usize>,
    },
    Block {
        nodes: Vec<Node>,
        /// Posição do `}`.
        close: usize,
    },
}

impl From<Node> for Entry {
    fn from(node: Node) -> Self {
        Entry {
            key: node.key,
            condition: node.condition,
            value: match node.value {
                NodeValue::Str { text, .. } => Value::Str(text),
                NodeValue::Block { nodes, .. } => {
                    Value::Block(nodes.into_iter().map(Entry::from).collect())
                }
            },
        }
    }
}

enum Tok {
    Str(String),
    Open,
    Close,
    Cond(String),
}

struct Token {
    tok: Tok,
    start: usize,
    end: usize,
}

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
}

fn line_at(src: &[u8], pos: usize) -> usize {
    1 + src.iter().take(pos).filter(|&&b| b == b'\n').count()
}

fn is_delimiter(b: u8) -> bool {
    b <= b' ' || matches!(b, b'"' | b'{' | b'}')
}

impl<'a> Lexer<'a> {
    fn new(src: &'a [u8]) -> Self {
        let pos = if src.starts_with(BOM) { BOM.len() } else { 0 };
        Self { src, pos }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.src.get(at).copied()
    }

    fn next_token(&mut self) -> Result<Option<Token>, VdfError> {
        loop {
            while self.byte(self.pos).is_some_and(|b| b <= b' ') {
                self.pos += 1;
            }
            let start = self.pos;
            let Some(b) = self.byte(start) else {
                return Ok(None);
            };
            let tok = match b {
                b'"' => self.quoted(start)?,
                b'{' => {
                    self.pos += 1;
                    Tok::Open
                }
                b'}' => {
                    self.pos += 1;
                    Tok::Close
                }
                b'/' if self.byte(start + 1) == Some(b'/') => {
                    while self.byte(self.pos).is_some_and(|b| b != b'\n') {
                        self.pos += 1;
                    }
                    continue;
                }
                b'[' => self.conditional(start)?,
                _ => self.unquoted(start),
            };
            return Ok(Some(Token {
                tok,
                start,
                end: self.pos,
            }));
        }
    }

    fn quoted(&mut self, start: usize) -> Result<Tok, VdfError> {
        let unterminated = || VdfError::UnterminatedString {
            line: line_at(self.src, start),
        };
        let mut buf = Vec::new();
        let mut i = start + 1;
        loop {
            match self.byte(i).ok_or_else(unterminated)? {
                b'"' => break,
                b'\\' => {
                    let next = self.byte(i + 1).ok_or_else(unterminated)?;
                    match next {
                        b'n' => buf.push(b'\n'),
                        b't' => buf.push(b'\t'),
                        b'\\' | b'"' => buf.push(next),
                        other => buf.extend([b'\\', other]),
                    }
                    i += 2;
                }
                other => {
                    buf.push(other);
                    i += 1;
                }
            }
        }
        self.pos = i + 1;
        Ok(Tok::Str(String::from_utf8_lossy(&buf).into_owned()))
    }

    fn conditional(&mut self, start: usize) -> Result<Tok, VdfError> {
        let rest = self.src.get(start + 1..).unwrap_or_default();
        let len =
            rest.iter()
                .position(|&b| b == b']')
                .ok_or(VdfError::UnterminatedConditional {
                    line: line_at(self.src, start),
                })?;
        let inner = rest.get(..len).unwrap_or_default();
        self.pos = start + 1 + len + 1;
        Ok(Tok::Cond(String::from_utf8_lossy(inner).into_owned()))
    }

    fn unquoted(&mut self, start: usize) -> Tok {
        let mut i = start;
        while self.byte(i).is_some_and(|b| !is_delimiter(b)) {
            i += 1;
        }
        self.pos = i;
        let text = self.src.get(start..i).unwrap_or_default();
        Tok::Str(String::from_utf8_lossy(text).into_owned())
    }
}

struct Pending {
    key: String,
    key_start: usize,
    condition: Option<Condition>,
}

struct Frame {
    pending: Pending,
    nodes: Vec<Node>,
}

fn current<'a>(stack: &'a mut [Frame], root: &'a mut Vec<Node>) -> &'a mut Vec<Node> {
    match stack.last_mut() {
        Some(frame) => &mut frame.nodes,
        None => root,
    }
}

fn parse_nodes(src: &[u8], max_depth: usize) -> Result<Vec<Node>, VdfError> {
    let mut lexer = Lexer::new(src);
    let mut root = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut pending: Option<Pending> = None;

    while let Some(token) = lexer.next_token()? {
        let line = || line_at(src, token.start);
        match token.tok {
            Tok::Str(text) => match pending.take() {
                None => {
                    pending = Some(Pending {
                        key: text,
                        key_start: token.start,
                        condition: None,
                    })
                }
                Some(p) => current(&mut stack, &mut root).push(Node {
                    key: p.key,
                    key_start: p.key_start,
                    condition: p.condition,
                    value: NodeValue::Str {
                        text,
                        span: token.start..token.end,
                    },
                }),
            },
            Tok::Open => {
                let p = pending
                    .take()
                    .ok_or_else(|| VdfError::UnexpectedOpen { line: line() })?;
                if stack.len() >= max_depth {
                    return Err(VdfError::TooDeep {
                        line: line(),
                        max: max_depth,
                    });
                }
                stack.push(Frame {
                    pending: p,
                    nodes: Vec::new(),
                });
            }
            Tok::Close => {
                if let Some(p) = pending {
                    return Err(VdfError::MissingValue {
                        line: line_at(src, p.key_start),
                        key: p.key,
                    });
                }
                let frame = stack
                    .pop()
                    .ok_or_else(|| VdfError::UnexpectedClose { line: line() })?;
                current(&mut stack, &mut root).push(Node {
                    key: frame.pending.key,
                    key_start: frame.pending.key_start,
                    condition: frame.pending.condition,
                    value: NodeValue::Block {
                        nodes: frame.nodes,
                        close: token.start,
                    },
                });
            }
            Tok::Cond(text) => {
                let stray = || VdfError::StrayConditional { line: line() };
                if let Some(p) = pending.as_mut() {
                    if p.condition.is_some() {
                        return Err(stray());
                    }
                    p.condition = Some(Condition {
                        text,
                        after_value: false,
                    });
                } else {
                    let last = current(&mut stack, &mut root)
                        .last_mut()
                        .filter(|n| n.condition.is_none())
                        .ok_or_else(stray)?;
                    last.condition = Some(Condition {
                        text,
                        after_value: true,
                    });
                }
            }
        }
    }

    if let Some(p) = pending {
        return Err(VdfError::MissingValue {
            line: line_at(src, p.key_start),
            key: p.key,
        });
    }
    if let Some(frame) = stack.last() {
        return Err(VdfError::UnclosedBlock {
            line: line_at(src, frame.pending.key_start),
        });
    }
    Ok(root)
}

// ---------------------------------------------------------------------------
// Edição cirúrgica: troca só os bytes necessários; o resto do arquivo fica igual.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    #[error(transparent)]
    Parse(#[from] VdfError),
    #[error("o caminho precisa de ao menos a raiz e a chave final")]
    PathTooShort,
    #[error("a raiz {key:?} não existe no arquivo")]
    RootMissing { key: String },
    #[error("{key:?} existe, mas é uma string e não um bloco")]
    NotABlock { key: String },
    #[error("{key:?} existe, mas é um bloco e não uma string")]
    NotAString { key: String },
}

fn find_node<'a>(nodes: &'a [Node], key: &str) -> Option<&'a Node> {
    find_index(nodes.iter().map(|n| n.key.as_str()), key).and_then(|i| nodes.get(i))
}

/// Define `path` (raiz, blocos..., chave final) como string em `src`. Cria a
/// chave e os blocos que faltarem, exceto a raiz. Comentários, espaçamento,
/// fim de linha e bytes que não são UTF-8 fora do trecho trocado ficam intactos.
pub fn set_string(src: &[u8], path: &[&str], value: &str) -> Result<Vec<u8>, EditError> {
    let (Some((&root_key, rest)), Some(&leaf)) = (path.split_first(), path.last()) else {
        return Err(EditError::PathTooShort);
    };
    if rest.is_empty() {
        return Err(EditError::PathTooShort);
    }
    let nodes = parse_nodes(src, DEFAULT_MAX_DEPTH)?;

    let root = find_node(&nodes, root_key).ok_or_else(|| EditError::RootMissing {
        key: root_key.to_string(),
    })?;
    let NodeValue::Block {
        nodes: root_nodes,
        close: root_close,
    } = &root.value
    else {
        return Err(EditError::NotABlock {
            key: root_key.to_string(),
        });
    };
    let mut level: &[Node] = root_nodes;
    let mut close_pos = *root_close;

    // Índice (em `path`) do primeiro elemento que ainda não existe.
    let mut idx = 1;
    while idx + 1 < path.len() {
        let key = path.get(idx).copied().unwrap_or_default();
        match find_node(level, key) {
            Some(Node {
                value: NodeValue::Block { nodes, close },
                ..
            }) => {
                level = nodes;
                close_pos = *close;
                idx += 1;
            }
            Some(_) => {
                return Err(EditError::NotABlock {
                    key: key.to_string(),
                });
            }
            None => break,
        }
    }

    let eol = detect_eol(src, b"\n");
    if idx + 1 == path.len() {
        match find_node(level, leaf) {
            Some(Node {
                value: NodeValue::Str { span, .. },
                ..
            }) => return Ok(splice(src, span.clone(), quote(value).as_bytes())),
            Some(_) => {
                return Err(EditError::NotAString {
                    key: leaf.to_string(),
                });
            }
            None => {}
        }
    }

    let keys = path.get(idx..).unwrap_or_default();
    let child_indent = child_indent(src, level.last().map(|n| n.key_start), close_pos);
    let rendered = render_chain(&child_indent, keys, value, eol);
    let line_start = line_start(src, close_pos);
    if only_blanks(src, line_start, close_pos) {
        Ok(splice(src, line_start..line_start, rendered.as_bytes()))
    } else {
        let text = format!("{}{rendered}", String::from_utf8_lossy(eol));
        Ok(splice(src, close_pos..close_pos, text.as_bytes()))
    }
}

fn splice(src: &[u8], range: Range<usize>, with: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + with.len());
    out.extend_from_slice(src.get(..range.start).unwrap_or_default());
    out.extend_from_slice(with);
    out.extend_from_slice(src.get(range.end..).unwrap_or_default());
    out
}

/// Primeiro fim de linha do texto (`\r\n` ou `\n`); `default` se não houver nenhum.
pub(crate) fn detect_eol<'a>(src: &[u8], default: &'a [u8]) -> &'a [u8] {
    match src.iter().position(|&b| b == b'\n') {
        Some(i) if i > 0 && src.get(i - 1) == Some(&b'\r') => b"\r\n",
        Some(_) => b"\n",
        None => default,
    }
}

fn line_start(src: &[u8], pos: usize) -> usize {
    src.get(..pos)
        .and_then(|head| head.iter().rposition(|&b| b == b'\n'))
        .map_or(0, |i| i + 1)
}

fn only_blanks(src: &[u8], from: usize, to: usize) -> bool {
    src.get(from..to)
        .is_some_and(|s| s.iter().all(|&b| b == b' ' || b == b'\t'))
}

fn indent_of_line(src: &[u8], pos: usize) -> Option<String> {
    let start = line_start(src, pos);
    only_blanks(src, start, pos)
        .then(|| String::from_utf8_lossy(src.get(start..pos).unwrap_or_default()).into_owned())
}

/// Copia o recuo do último filho; sem filhos, o do `}` mais um tab.
fn child_indent(src: &[u8], last_child_key: Option<usize>, close: usize) -> String {
    last_child_key
        .and_then(|pos| indent_of_line(src, pos))
        .unwrap_or_else(|| format!("{}\t", indent_of_line(src, close).unwrap_or_default()))
}

fn render_chain(indent: &str, keys: &[&str], value: &str, eol: &[u8]) -> String {
    let eol = String::from_utf8_lossy(eol);
    match keys {
        [] => String::new(),
        [leaf] => format!("{indent}{}\t\t{}{eol}", quote(leaf), quote(value)),
        [head, tail @ ..] => format!(
            "{indent}{}{eol}{indent}{{{eol}{}{indent}}}{eol}",
            quote(head),
            render_chain(&format!("{indent}\t"), tail, value, eol.as_bytes()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"// comentário inicial
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Games\\Steam"
		"label"		""
		"apps"
		{
			"730"		"123456"
		}
	}
	"contentstatsid"		"-1"
}
"#;

    #[test]
    fn parses_nested_blocks_and_escapes() {
        let doc = parse(SAMPLE).unwrap();
        assert_eq!(
            doc.get_str(&["libraryfolders", "0", "path"]),
            Some(r"C:\Games\Steam")
        );
        assert_eq!(
            doc.get_str(&["libraryfolders", "0", "apps", "730"]),
            Some("123456")
        );
        assert_eq!(
            doc.get_str(&["LIBRARYFOLDERS", "contentstatsid"]),
            Some("-1")
        );
        assert_eq!(doc.get_path(&["libraryfolders", "nope"]), None);
    }

    #[test]
    fn handles_unquoted_keys_comments_bom_and_conditionals() {
        let src = "\u{feff}Root // fim de linha\n{\n  a b\n  // solto\n  c [$WIN32] d\n  e f [$X360]\n  /x /y\n  sub [$OSX]\n  {\n    k v\n  }\n  blk\n  {\n  } [$LINUX]\n}\n";
        let doc = parse(src).unwrap();
        let Some(Value::Block(root)) = doc.get("Root") else {
            panic!("sem Root");
        };
        let by_key = |k: &str| root.iter().find(|e| e.key == k).unwrap();
        assert_eq!(by_key("a").value.as_str(), Some("b"));
        assert_eq!(
            by_key("c").condition,
            Some(Condition {
                text: "$WIN32".into(),
                after_value: false
            })
        );
        assert_eq!(
            by_key("e").condition,
            Some(Condition {
                text: "$X360".into(),
                after_value: true
            })
        );
        assert_eq!(by_key("/x").value.as_str(), Some("/y"));
        let sub = by_key("sub");
        assert_eq!(sub.condition.as_ref().map(|c| c.after_value), Some(false));
        assert_eq!(sub.value.as_block().map(<[Entry]>::len), Some(1));
        assert_eq!(
            by_key("blk").condition.as_ref().map(|c| c.after_value),
            Some(true)
        );
    }

    #[test]
    fn keeps_repeated_keys_in_order_and_last_wins_on_lookup() {
        let doc = parse(r#""a" "1" "b" "x" "a" "2" "A" "3""#).unwrap();
        let keys: Vec<_> = doc.entries.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["a", "b", "a", "A"]);
        assert_eq!(doc.get_str(&["a"]), Some("2"));
        assert_eq!(doc.get_str(&["A"]), Some("3"));
    }

    #[test]
    fn unknown_escapes_stay_and_quoted_braces_are_values() {
        let doc = parse(r#""k" "a\qb\"\n\t\\" "s" "{""#).unwrap();
        assert_eq!(doc.get_str(&["k"]), Some("a\\qb\"\n\t\\"));
        assert_eq!(doc.get_str(&["s"]), Some("{"));
    }

    #[test]
    fn round_trip_preserves_order_content_and_conditionals() {
        let src = "\"R\" [$A]\n{\n\t\"k\" [$B]\t\t\"v\\n\\\"x\"\n\t\"dup\"\t\t\"1\"\n\t\"dup\"\t\t\"2\"\n\t\"s\"\n\t{\n\t\t\"z\"\t\t\"\"\n\t} [$C]\n}\n";
        let doc = parse(src).unwrap();
        let written = to_string(&doc).unwrap();
        assert_eq!(parse(&written).unwrap(), doc);
        assert_eq!(written, src);
    }

    #[test]
    fn non_utf8_bytes_do_not_panic() {
        let doc = parse_bytes(b"\"k\" \"a\xFFb\"").unwrap();
        assert_eq!(doc.get_str(&["k"]), Some("a\u{fffd}b"));
    }

    #[test]
    fn malformed_input_reports_the_line() {
        let cases: &[(&str, VdfError)] = &[
            ("\"a\" \"b\"\n\"c", VdfError::UnterminatedString { line: 2 }),
            ("\n\n\"a\" \"b\\", VdfError::UnterminatedString { line: 3 }),
            ("a b\n[$X", VdfError::UnterminatedConditional { line: 2 }),
            ("a b\n{", VdfError::UnexpectedOpen { line: 2 }),
            ("a b\n\n}", VdfError::UnexpectedClose { line: 3 }),
            (
                "a b\nc",
                VdfError::MissingValue {
                    line: 2,
                    key: "c".into(),
                },
            ),
            (
                "a\n{\n k\n}",
                VdfError::MissingValue {
                    line: 3,
                    key: "k".into(),
                },
            ),
            ("x y\na\n{\n b\n{\n", VdfError::UnclosedBlock { line: 4 }),
            ("[$X] a b", VdfError::StrayConditional { line: 1 }),
            ("a b [$X] [$Y]", VdfError::StrayConditional { line: 1 }),
        ];
        for (src, want) in cases {
            assert_eq!(parse(src).as_ref().unwrap_err(), want, "entrada: {src:?}");
        }
    }

    #[test]
    fn depth_limit_is_enforced_without_overflowing_the_stack() {
        let deep = "a{".repeat(100_000);
        assert!(matches!(
            parse(&deep),
            Err(VdfError::TooDeep { max: 256, .. })
        ));

        let ok = format!("{}k v{}", "a{".repeat(256), "}".repeat(256));
        assert!(parse(&ok).is_ok());
        let over = format!("{}k v{}", "a{".repeat(257), "}".repeat(257));
        assert!(matches!(parse(&over), Err(VdfError::TooDeep { .. })));
        assert!(parse_with_max_depth(b"a{b{k v}}", 1).is_err());
    }

    #[test]
    fn writer_refuses_documents_deeper_than_the_limit() {
        let mut entries = vec![Entry::string("k", "v")];
        for _ in 0..300 {
            entries = vec![Entry::block("a", entries)];
        }
        assert_eq!(
            to_string(&Document { entries }),
            Err(VdfError::WriteTooDeep { max: 256 })
        );
    }

    const LOCAL: &str = "\"UserLocalConfigStore\"\r\n{\r\n\t\"Software\"\r\n\t{\r\n\t\t\"Valve\"\r\n\t\t{\r\n\t\t\t\"Steam\"\r\n\t\t\t{\r\n\t\t\t\t\"apps\"\r\n\t\t\t\t{\r\n\t\t\t\t\t\"730\"\r\n\t\t\t\t\t{\r\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\r\n\t\t\t\t\t\t\"Playtime\"\t\t\"5\"\r\n\t\t\t\t\t}\r\n\t\t\t\t}\r\n\t\t\t}\r\n\t\t}\r\n\t}\r\n}\r\n";
    const LAUNCH: [&str; 7] = [
        "UserLocalConfigStore",
        "Software",
        "Valve",
        "Steam",
        "apps",
        "730",
        "LaunchOptions",
    ];

    #[test]
    fn set_string_replaces_only_the_value_bytes() {
        let out = set_string(LOCAL.as_bytes(), &LAUNCH, "-novid -console").unwrap();
        let want = LOCAL.replace("\"-novid\"", "\"-novid -console\"");
        assert_eq!(String::from_utf8(out).unwrap(), want);
    }

    #[test]
    fn set_string_escapes_and_is_idempotent() {
        let once = set_string(LOCAL.as_bytes(), &LAUNCH, r#"+exec "a\b""#).unwrap();
        let twice = set_string(&once, &LAUNCH, r#"+exec "a\b""#).unwrap();
        assert_eq!(once, twice);
        let doc = parse_bytes(&once).unwrap();
        assert_eq!(doc.get_str(&LAUNCH), Some(r#"+exec "a\b""#));
    }

    #[test]
    fn set_string_inserts_missing_key_with_matching_indent_and_eol() {
        let src = LOCAL.replace("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\r\n", "");
        let out = String::from_utf8(set_string(src.as_bytes(), &LAUNCH, "-w 1").unwrap()).unwrap();
        assert!(
            out.contains("\"730\"\r\n\t\t\t\t\t{\r\n\t\t\t\t\t\t\"Playtime\"\t\t\"5\"\r\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-w 1\"\r\n\t\t\t\t\t}\r\n"),
            "{out:?}"
        );
        assert_eq!(parse(&out).unwrap().get_str(&LAUNCH), Some("-w 1"));
    }

    #[test]
    fn set_string_creates_missing_nested_blocks() {
        let src = "\"Root\"\n{\n\t\"apps\"\n\t{\n\t}\n}\n";
        let out = set_string(
            src.as_bytes(),
            &["Root", "apps", "730", "LaunchOptions"],
            "-x",
        )
        .unwrap();
        let doc = parse_bytes(&out).unwrap();
        assert_eq!(
            doc.get_str(&["Root", "apps", "730", "LaunchOptions"]),
            Some("-x")
        );
        assert!(String::from_utf8(out).unwrap().starts_with(
            "\"Root\"\n{\n\t\"apps\"\n\t{\n\t\t\"730\"\n\t\t{\n\t\t\t\"LaunchOptions\"\t\t\"-x\"\n\t\t}\n\t}\n}\n"
        ));
    }

    #[test]
    fn set_string_handles_close_brace_on_same_line() {
        let src = "\"R\" { \"a\" \"b\" }";
        let out = set_string(src.as_bytes(), &["R", "n"], "v").unwrap();
        let doc = parse_bytes(&out).unwrap();
        assert_eq!(doc.get_str(&["R", "n"]), Some("v"));
        assert_eq!(doc.get_str(&["R", "a"]), Some("b"));
    }

    #[test]
    fn set_string_keeps_comments_foreign_bytes_and_case_variants() {
        let mut src = b"// topo\n\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"valve\" { \"Steam\" { \"apps\" { \"730\" { \"LaunchOptions\" \"old\" } } } }\n\t}\n\t\"junk\" \"\xFF\xFE\"\n}\n".to_vec();
        let out = set_string(&src, &LAUNCH, "new").unwrap();
        src.truncate(src.windows(5).position(|w| w == b"\"old\"").unwrap());
        assert!(out.starts_with(&src));
        assert!(out.ends_with(b"\"junk\" \"\xFF\xFE\"\n}\n"));
        assert_eq!(parse_bytes(&out).unwrap().get_str(&LAUNCH), Some("new"));
    }

    #[test]
    fn set_string_reports_structural_problems() {
        let p = |path: &[&str]| set_string(LOCAL.as_bytes(), path, "x").unwrap_err();
        assert_eq!(p(&["A"]), EditError::PathTooShort);
        assert!(matches!(p(&["Nope", "k"]), EditError::RootMissing { .. }));
        assert!(matches!(
            p(&[
                "UserLocalConfigStore",
                "Software",
                "Valve",
                "Steam",
                "apps",
                "730",
                "Playtime",
                "x"
            ]),
            EditError::NotABlock { .. }
        ));
        assert!(matches!(
            p(&["UserLocalConfigStore", "Software"]),
            EditError::NotAString { .. }
        ));
        assert!(matches!(
            set_string(b"a {", &["a", "k"], "x"),
            Err(EditError::Parse(VdfError::UnclosedBlock { line: 1 }))
        ));
    }
}
