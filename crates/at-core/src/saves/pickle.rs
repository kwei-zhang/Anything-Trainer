//! Python pickles, as in Ren'Py saves. The pickle is read without running
//! anything: objects stay as their class name and data. Ren'Py's `log` is
//! `(roots, rollback log)`; only the roots are listed, as `store.gold`
//! and so on, because they are the game's current values.

use std::collections::HashMap;
use std::ops::Range;

use super::{Leaf, Scalar, Style as Any, index, join};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    /// Binary ints (`K`, `M`, `J`, `LONG1`); `long1` when protocol 2+.
    Int {
        long1: bool,
    },
    /// Text ints (`I`), protocol 0 and 1.
    IntText,
    BinFloat,
    FloatText,
    /// NEWTRUE / NEWFALSE.
    NewBool,
    /// `I01` / `I00`.
    BoolText,
    /// Unicode text: `X`, or `0x8c` (protocol 4) when `short`.
    Unicode {
        short: bool,
    },
    /// Python 2 byte strings: `T`, short `U`.
    Bytes,
}

const MAX_NODES: usize = 20_000_000;

#[derive(Debug)]
enum Node {
    Scalar(Scalar, Range<usize>, Style, Option<usize>),
    Dict(Vec<(usize, usize)>),
    List(Vec<usize>),
    Tuple(Vec<usize>),
    Obj {
        state: Option<usize>,
        dict: Vec<(usize, usize)>,
        list: Vec<usize>,
    },
    Global(String),
    Other,
}

struct Vm<'a> {
    b: &'a [u8],
    i: usize,
    nodes: Vec<Node>,
    stack: Vec<usize>,
    marks: Vec<usize>,
    memo: HashMap<u64, usize>,
    proto: u8,
    /// Position of the current frame's length (protocol 4+).
    frame: Option<usize>,
}

impl Vm<'_> {
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("Python pickle: {what} at byte {}", self.i))
    }

    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if self.i + n > self.b.len() {
            return self.err("the data ends early");
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn line(&mut self) -> Result<String, String> {
        let rest = &self.b[self.i..];
        let n = rest
            .iter()
            .position(|&c| c == b'\n')
            .ok_or("Python pickle: a line doesn't end")?;
        let s = String::from_utf8_lossy(&rest[..n]).into_owned();
        self.i += n + 1;
        Ok(s)
    }

    fn add(&mut self, n: Node) -> Result<usize, String> {
        if self.nodes.len() >= MAX_NODES {
            return self.err("too many values");
        }
        self.nodes.push(n);
        Ok(self.nodes.len() - 1)
    }

    fn push(&mut self, n: Node) -> Result<(), String> {
        let id = self.add(n)?;
        self.stack.push(id);
        Ok(())
    }

    fn scalar(&mut self, v: Scalar, start: usize, style: Style) -> Result<(), String> {
        let frame = self.frame;
        self.push(Node::Scalar(v, start..self.i, style, frame))
    }

    fn pop(&mut self) -> Result<usize, String> {
        match self.stack.pop() {
            Some(v) => Ok(v),
            None => self.err("the stack is empty"),
        }
    }

    fn top(&self) -> Result<usize, String> {
        match self.stack.last() {
            Some(&v) => Ok(v),
            None => self.err("the stack is empty"),
        }
    }

    fn pop_mark(&mut self) -> Result<Vec<usize>, String> {
        let Some(m) = self.marks.pop() else {
            return self.err("no mark");
        };
        if m > self.stack.len() {
            return self.err("bad mark");
        }
        Ok(self.stack.split_off(m))
    }

    fn class_name(&self, id: usize) -> String {
        match &self.nodes[id] {
            Node::Global(n) => n.clone(),
            _ => "?".into(),
        }
    }

    fn set_items(&mut self, target: usize, items: Vec<usize>) -> Result<(), String> {
        let pairs: Vec<(usize, usize)> = items
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| (c[0], c[1]))
            .collect();
        match &mut self.nodes[target] {
            Node::Dict(d) | Node::Obj { dict: d, .. } => d.extend(pairs),
            _ => {}
        }
        Ok(())
    }

    fn append(&mut self, target: usize, items: Vec<usize>) {
        match &mut self.nodes[target] {
            Node::List(l) | Node::Obj { list: l, .. } => l.extend(items),
            _ => {}
        }
    }

    fn obj(&mut self, _class: String) -> Result<(), String> {
        self.push(Node::Obj {
            state: None,
            dict: Vec::new(),
            list: Vec::new(),
        })
    }

    fn run(&mut self) -> Result<usize, String> {
        loop {
            let start = self.i;
            let op = self.u8()?;
            match op {
                0x80 => self.proto = self.u8()?,
                0x95 => {
                    self.frame = Some(self.i);
                    self.u64()?;
                }
                b'.' => return self.pop(),
                b'(' => self.marks.push(self.stack.len()),
                b'0' => {
                    self.pop()?;
                }
                b'1' => {
                    self.pop_mark()?;
                }
                b'2' => {
                    let t = self.top()?;
                    self.stack.push(t);
                }
                // Numbers.
                b'K' => {
                    let v = i64::from(self.u8()?);
                    self.scalar(
                        Scalar::Int(v),
                        start,
                        Style::Int {
                            long1: self.proto >= 2,
                        },
                    )?;
                }
                b'M' => {
                    let v = i64::from(self.u16()?);
                    self.scalar(
                        Scalar::Int(v),
                        start,
                        Style::Int {
                            long1: self.proto >= 2,
                        },
                    )?;
                }
                b'J' => {
                    let v = i64::from(self.u32()? as i32);
                    self.scalar(
                        Scalar::Int(v),
                        start,
                        Style::Int {
                            long1: self.proto >= 2,
                        },
                    )?;
                }
                0x8a | 0x8b => {
                    let n = if op == 0x8a {
                        usize::from(self.u8()?)
                    } else {
                        self.u32()? as usize
                    };
                    let bytes = self.take(n)?.to_vec();
                    if n <= 8 {
                        let mut buf = if bytes.last().is_some_and(|b| b & 0x80 != 0) {
                            [0xFF; 8]
                        } else {
                            [0; 8]
                        };
                        buf[..n].copy_from_slice(&bytes);
                        let v = i64::from_le_bytes(buf);
                        self.scalar(Scalar::Int(v), start, Style::Int { long1: true })?;
                    } else {
                        self.push(Node::Other)?;
                    }
                }
                b'I' => {
                    let l = self.line()?;
                    match l.as_str() {
                        "00" => self.scalar(Scalar::Bool(false), start, Style::BoolText)?,
                        "01" => self.scalar(Scalar::Bool(true), start, Style::BoolText)?,
                        _ => match l.parse::<i64>() {
                            Ok(v) => self.scalar(Scalar::Int(v), start, Style::IntText)?,
                            Err(_) => self.push(Node::Other)?,
                        },
                    }
                }
                b'L' => {
                    let l = self.line()?;
                    match l.trim_end_matches('L').parse::<i64>() {
                        Ok(v) => self.scalar(Scalar::Int(v), start, Style::IntText)?,
                        Err(_) => self.push(Node::Other)?,
                    }
                }
                b'G' => {
                    let v = f64::from_be_bytes(self.take(8)?.try_into().unwrap());
                    if v.is_finite() {
                        self.scalar(Scalar::Float(v), start, Style::BinFloat)?;
                    } else {
                        self.push(Node::Other)?;
                    }
                }
                b'F' => {
                    let l = self.line()?;
                    match l.parse::<f64>() {
                        Ok(v) if v.is_finite() => {
                            self.scalar(Scalar::Float(v), start, Style::FloatText)?
                        }
                        _ => self.push(Node::Other)?,
                    }
                }
                b'N' => self.push(Node::Other)?,
                0x88 => self.scalar(Scalar::Bool(true), start, Style::NewBool)?,
                0x89 => self.scalar(Scalar::Bool(false), start, Style::NewBool)?,
                // Text.
                b'X' | 0x8c | 0x8d => {
                    let n = match op {
                        b'X' => self.u32()? as usize,
                        0x8c => usize::from(self.u8()?),
                        _ => self.u64()? as usize,
                    };
                    let raw = self.take(n)?.to_vec();
                    match String::from_utf8(raw) {
                        Ok(s) if op != 0x8d => {
                            let style = Style::Unicode { short: op == 0x8c };
                            self.scalar(Scalar::Str(s), start, style)?
                        }
                        Ok(s) => self.push(Node::Scalar(
                            Scalar::Str(s),
                            0..0,
                            Style::Unicode { short: false },
                            None,
                        ))?,
                        Err(_) => self.push(Node::Other)?,
                    }
                }
                b'T' | b'U' => {
                    let n = if op == b'T' {
                        self.u32()? as usize
                    } else {
                        usize::from(self.u8()?)
                    };
                    let raw = self.take(n)?.to_vec();
                    match String::from_utf8(raw) {
                        Ok(s) => self.scalar(Scalar::Str(s), start, Style::Bytes)?,
                        Err(_) => self.push(Node::Other)?,
                    }
                }
                b'S' | b'V' => {
                    // Text forms; read for names but not listed as values.
                    let l = self.line()?;
                    let s = l.trim_matches(|c| c == '\'' || c == '"').to_string();
                    self.push(Node::Scalar(
                        Scalar::Str(s),
                        0..0,
                        Style::Unicode { short: false },
                        None,
                    ))?;
                }
                b'B' | b'C' | 0x8e | 0x96 => {
                    let n = match op {
                        b'B' => self.u32()? as usize,
                        b'C' => usize::from(self.u8()?),
                        _ => self.u64()? as usize,
                    };
                    self.take(n)?;
                    self.push(Node::Other)?;
                }
                // Containers.
                b'}' => self.push(Node::Dict(Vec::new()))?,
                b']' => self.push(Node::List(Vec::new()))?,
                b')' => self.push(Node::Tuple(Vec::new()))?,
                0x8f => self.push(Node::Other)?,
                0x91 => {
                    self.pop_mark()?;
                    self.push(Node::Other)?;
                }
                0x90 => {
                    self.pop_mark()?;
                }
                b'd' => {
                    let items = self.pop_mark()?;
                    let d = self.add(Node::Dict(Vec::new()))?;
                    self.set_items(d, items)?;
                    self.stack.push(d);
                }
                b'l' => {
                    let items = self.pop_mark()?;
                    self.push(Node::List(items))?;
                }
                b't' => {
                    let items = self.pop_mark()?;
                    self.push(Node::Tuple(items))?;
                }
                0x85..=0x87 => {
                    let n = usize::from(op - 0x84);
                    if self.stack.len() < n {
                        return self.err("the stack is empty");
                    }
                    let items = self.stack.split_off(self.stack.len() - n);
                    self.push(Node::Tuple(items))?;
                }
                b'a' => {
                    let v = self.pop()?;
                    let t = self.top()?;
                    self.append(t, vec![v]);
                }
                b'e' => {
                    let items = self.pop_mark()?;
                    let t = self.top()?;
                    self.append(t, items);
                }
                b's' => {
                    let v = self.pop()?;
                    let k = self.pop()?;
                    let t = self.top()?;
                    self.set_items(t, vec![k, v])?;
                }
                b'u' => {
                    let items = self.pop_mark()?;
                    let t = self.top()?;
                    self.set_items(t, items)?;
                }
                // Memo.
                b'p' | b'q' | b'r' | 0x94 => {
                    let key = match op {
                        b'p' => self.line()?.parse().unwrap_or(u64::MAX),
                        b'q' => u64::from(self.u8()?),
                        b'r' => u64::from(self.u32()?),
                        _ => self.memo.len() as u64,
                    };
                    let t = self.top()?;
                    self.memo.insert(key, t);
                }
                b'g' | b'h' | b'j' => {
                    let key = match op {
                        b'g' => self.line()?.parse().unwrap_or(u64::MAX),
                        b'h' => u64::from(self.u8()?),
                        _ => u64::from(self.u32()?),
                    };
                    match self.memo.get(&key) {
                        Some(&v) => self.stack.push(v),
                        None => return self.err("unknown memo entry"),
                    }
                }
                // Objects.
                b'c' => {
                    let module = self.line()?;
                    let name = self.line()?;
                    self.push(Node::Global(format!("{module}.{name}")))?;
                }
                0x93 => {
                    let name = self.pop()?;
                    let module = self.pop()?;
                    let text = |vm: &Self, id: usize| match &vm.nodes[id] {
                        Node::Scalar(Scalar::Str(s), ..) => s.clone(),
                        _ => "?".into(),
                    };
                    let g = format!("{}.{}", text(self, module), text(self, name));
                    self.push(Node::Global(g))?;
                }
                b'R' => {
                    let args = self.pop()?;
                    let f = self.pop()?;
                    let mut class = self.class_name(f);
                    // copyreg._reconstructor(cls, base, state): the class
                    // is the first argument.
                    if class.ends_with("_reconstructor")
                        && let Node::Tuple(a) = &self.nodes[args]
                        && let Some(&c) = a.first()
                    {
                        class = self.class_name(c);
                    }
                    self.obj(class)?;
                }
                0x81 => {
                    self.pop()?;
                    let cls = self.pop()?;
                    let class = self.class_name(cls);
                    self.obj(class)?;
                }
                0x92 => {
                    self.pop()?;
                    self.pop()?;
                    let cls = self.pop()?;
                    let class = self.class_name(cls);
                    self.obj(class)?;
                }
                b'i' => {
                    let module = self.line()?;
                    let name = self.line()?;
                    self.pop_mark()?;
                    self.obj(format!("{module}.{name}"))?;
                }
                b'o' => {
                    let items = self.pop_mark()?;
                    let class = items.first().map_or("?".into(), |&c| self.class_name(c));
                    self.obj(class)?;
                }
                b'b' => {
                    let state = self.pop()?;
                    let t = self.top()?;
                    if let Node::Obj { state: s, .. } = &mut self.nodes[t] {
                        *s = Some(state);
                    }
                }
                b'P' => {
                    self.line()?;
                    self.push(Node::Other)?;
                }
                b'Q' => {
                    self.pop()?;
                    self.push(Node::Other)?;
                }
                0x82 => {
                    self.u8()?;
                    self.push(Node::Other)?;
                }
                0x83 => {
                    self.u16()?;
                    self.push(Node::Other)?;
                }
                0x84 => {
                    self.u32()?;
                    self.push(Node::Other)?;
                }
                _ => {
                    self.i -= 1;
                    return self.err(&format!("unsupported opcode {op:#04x}"));
                }
            }
        }
    }
}

struct Flat<'a> {
    nodes: &'a [Node],
    seen: Vec<bool>,
    out: Vec<Leaf>,
}

impl Flat<'_> {
    fn key(&self, id: usize, k: usize) -> String {
        match &self.nodes[id] {
            Node::Scalar(Scalar::Str(s), ..) => s.clone(),
            Node::Scalar(Scalar::Int(i), ..) => i.to_string(),
            _ => format!("{{{k}}}"),
        }
    }

    fn pairs(&mut self, path: &str, pairs: &[(usize, usize)], depth: usize) {
        for (k, &(key, value)) in pairs.iter().enumerate() {
            let p = join(path, &self.key(key, k));
            self.walk(value, &p, depth + 1);
        }
    }

    fn walk(&mut self, id: usize, path: &str, depth: usize) {
        if depth > 200 || self.seen[id] {
            return;
        }
        self.seen[id] = true;
        match &self.nodes[id] {
            Node::Scalar(v, span, style, frame) => {
                if !span.is_empty() {
                    self.out.push(Leaf {
                        path: path.to_string(),
                        value: v.clone(),
                        span: span.clone(),
                        style: Any::Pickle(*style),
                        lengths: frame.map(|f| (f, 8)).into_iter().collect(),
                    });
                }
            }
            Node::Dict(d) => self.pairs(path, d, depth),
            Node::List(l) | Node::Tuple(l) => {
                for (k, &v) in l.iter().enumerate() {
                    self.walk(v, &index(path, k), depth + 1);
                }
            }
            Node::Obj {
                state, dict, list, ..
            } => {
                self.pairs(path, dict, depth);
                for (k, &v) in list.iter().enumerate() {
                    self.walk(v, &index(path, k), depth + 1);
                }
                if let Some(s) = *state {
                    match &self.nodes[s] {
                        // (dict state, slot state)
                        Node::Tuple(t) if t.len() == 2 => {
                            for &half in t {
                                if let Node::Dict(d) = &self.nodes[half] {
                                    self.pairs(path, d, depth);
                                }
                            }
                        }
                        Node::Dict(d) => self.pairs(path, d, depth),
                        _ => self.walk(s, &join(path, "(state)"), depth + 1),
                    }
                }
            }
            Node::Global(_) | Node::Other => {}
        }
    }
}

pub fn leaves(bytes: &[u8]) -> Result<Vec<Leaf>, String> {
    let mut vm = Vm {
        b: bytes,
        i: 0,
        nodes: Vec::new(),
        stack: Vec::new(),
        marks: Vec::new(),
        memo: HashMap::new(),
        proto: 0,
        frame: None,
    };
    let root = vm.run()?;
    let nodes = vm.nodes;
    let mut f = Flat {
        nodes: &nodes,
        seen: vec![false; nodes.len()],
        out: Vec::new(),
    };
    // Ren'Py: (roots, log). Only the roots hold current values.
    match &nodes[root] {
        Node::Tuple(t)
            if t.len() == 2 && matches!(nodes[t[0]], Node::Dict(_) | Node::Obj { .. }) =>
        {
            f.walk(t[0], "", 0);
        }
        _ => f.walk(root, "", 0),
    }
    Ok(f.out)
}

pub fn encode(style: Style, v: &Scalar) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match (style, v) {
        (Style::Int { long1 }, Scalar::Int(i)) => match *i {
            0..=0xFF => out.extend([b'K', *i as u8]),
            0x100..=0xFFFF => {
                out.push(b'M');
                out.extend((*i as u16).to_le_bytes());
            }
            _ if i32::try_from(*i).is_ok() => {
                out.push(b'J');
                out.extend((*i as i32).to_le_bytes());
            }
            _ if long1 => {
                let le = i.to_le_bytes();
                let mut n = 8;
                while n > 1
                    && ((le[n - 1] == 0 && le[n - 2] & 0x80 == 0)
                        || (le[n - 1] == 0xFF && le[n - 2] & 0x80 != 0))
                {
                    n -= 1;
                }
                out.extend([0x8a, n as u8]);
                out.extend(&le[..n]);
            }
            _ => out.extend(format!("L{i}L\n").into_bytes()),
        },
        (Style::IntText, Scalar::Int(i)) => out.extend(format!("I{i}\n").into_bytes()),
        (Style::BinFloat | Style::FloatText, Scalar::Float(_) | Scalar::Int(_)) => {
            let f = match v {
                Scalar::Float(f) => *f,
                Scalar::Int(i) => *i as f64,
                _ => unreachable!(),
            };
            if style == Style::BinFloat {
                out.push(b'G');
                out.extend(f.to_be_bytes());
            } else {
                out.extend(format!("F{f:?}\n").into_bytes());
            }
        }
        (Style::NewBool, Scalar::Bool(b)) => out.push(if *b { 0x88 } else { 0x89 }),
        (Style::BoolText, Scalar::Bool(b)) => {
            out.extend(if *b { b"I01\n" } else { b"I00\n" });
        }
        (Style::Unicode { short }, Scalar::Str(s)) => {
            if short && s.len() < 256 {
                out.extend([0x8c, s.len() as u8]);
            } else {
                out.push(b'X');
                out.extend((s.len() as u32).to_le_bytes());
            }
            out.extend(s.as_bytes());
        }
        (Style::Bytes, Scalar::Str(s)) => {
            if s.len() < 256 {
                out.extend([b'U', s.len() as u8]);
            } else {
                out.push(b'T');
                out.extend((s.len() as u32).to_le_bytes());
            }
            out.extend(s.as_bytes());
        }
        _ => return Err(format!("can't write a {} here.", v.kind())),
    }
    Ok(out)
}
