//! Calling functions inside the game: a list of calls is written into the
//! game's memory and run by a small x64 routine on a thread the trainer
//! starts there. The routine attaches the thread to the scripting runtime
//! first and detaches it afterwards, as the runtime requires.

use std::sync::OnceLock;
use std::time::Duration;

use iced_x86::BlockEncoderOptions;
use iced_x86::code_asm::{
    CodeAssembler, ptr, qword_ptr, r8, r9, rax, rbx, rcx, rdi, rdx, rsi, rsp,
};

use crate::memory::MemorySource;

/// Bytes before the first call entry.
const HEADER: usize = 0x40;
/// One call: function, four arguments, result.
const ENTRY: usize = 0x30;
/// Longest a batch may run before the game is assumed stuck.
pub const TIMEOUT: Duration = Duration::from_secs(20);
/// How an [`Executor`] says a thread ran past its timeout.
pub const TIMED_OUT: &str = "The game didn't finish the calls in time";
/// Most calls in one batch.
pub const MAX_CALLS: usize = 40_000;

/// Starts code inside the game. Implemented for live Windows processes by
/// `at-mem`, and by [`super::fake::FakeRuntime`] for tests.
pub trait Executor: MemorySource {
    /// Reserve `size` bytes of memory in the game.
    fn alloc(&self, size: usize, executable: bool) -> Result<u64, String>;
    fn free(&self, addr: u64);
    /// Run `start(param)` on a new thread in the game and wait for it.
    /// After `timeout` it returns an error starting with [`TIMED_OUT`]: the
    /// thread may still be running then.
    fn run_thread(&self, start: u64, param: u64, timeout: Duration) -> Result<(), String>;
}

/// The runtime functions that wrap every batch. Zero means "skip".
#[derive(Debug, Clone, Copy, Default)]
pub struct Prologue {
    /// Returns the runtime's domain.
    pub domain: u64,
    /// `attach(domain)` returns a thread handle.
    pub attach: u64,
    /// `detach(thread)`.
    pub detach: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    Int(u64),
    /// Address of a string added with [`Batch::string`].
    Str(usize),
    /// Address of a buffer added with [`Batch::buffer`].
    Buf(usize),
}

impl From<u64> for Arg {
    fn from(v: u64) -> Arg {
        Arg::Int(v)
    }
}

/// Calls to run in order on one thread.
#[derive(Debug, Default, Clone)]
pub struct Batch {
    calls: Vec<(u64, [Arg; 4])>,
    strings: Vec<Vec<u8>>,
    buffers: Vec<Vec<u8>>,
}

/// What a batch left behind.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// Each call's return value (all 64 bits of rax).
    pub results: Vec<u64>,
    /// Each buffer's contents after the calls.
    pub buffers: Vec<Vec<u8>>,
    /// What the prologue's domain function returned.
    pub domain: u64,
}

fn align8(n: usize) -> usize {
    n.div_ceil(8) * 8
}

impl Batch {
    pub fn new() -> Batch {
        Batch::default()
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    /// Add a call of `func` with up to four arguments. Returns its index.
    pub fn call(&mut self, func: u64, args: &[Arg]) -> usize {
        assert!(args.len() <= 4, "at most four arguments");
        let mut a = [Arg::Int(0); 4];
        a[..args.len()].copy_from_slice(args);
        self.calls.push((func, a));
        self.calls.len() - 1
    }

    /// A NUL-terminated string in the game's memory.
    pub fn string(&mut self, s: &str) -> Arg {
        let mut bytes = s.as_bytes().to_vec();
        bytes.push(0);
        if let Some(i) = self.strings.iter().position(|b| *b == bytes) {
            return Arg::Str(i);
        }
        self.strings.push(bytes);
        Arg::Str(self.strings.len() - 1)
    }

    /// A buffer in the game's memory, starting with `init`. Its contents
    /// after the batch are in [`Output::buffers`].
    pub fn buffer(&mut self, init: Vec<u8>) -> Arg {
        self.buffers.push(init);
        Arg::Buf(self.buffers.len() - 1)
    }

    /// Bytes of game memory the batch's data needs.
    pub fn data_size(&self) -> usize {
        HEADER
            + ENTRY * self.calls.len()
            + self.strings.iter().map(|s| align8(s.len())).sum::<usize>()
            + self
                .buffers
                .iter()
                .map(|b| align8(b.len().max(8)))
                .sum::<usize>()
    }

    /// Offsets of the strings and buffers within the data.
    fn offsets(&self) -> (Vec<usize>, Vec<usize>) {
        let mut at = HEADER + ENTRY * self.calls.len();
        let strings = self
            .strings
            .iter()
            .map(|s| {
                let o = at;
                at += align8(s.len());
                o
            })
            .collect();
        let buffers = self
            .buffers
            .iter()
            .map(|b| {
                let o = at;
                at += align8(b.len().max(8));
                o
            })
            .collect();
        (strings, buffers)
    }

    /// The data as it is written to `base` in the game.
    pub fn layout(&self, base: u64, prologue: Prologue) -> Vec<u8> {
        let mut data = vec![0u8; self.data_size()];
        let put = |data: &mut Vec<u8>, at: usize, v: u64| {
            data[at..at + 8].copy_from_slice(&v.to_le_bytes());
        };
        put(&mut data, 0x00, self.calls.len() as u64);
        put(&mut data, 0x08, prologue.domain);
        put(&mut data, 0x10, prologue.attach);
        put(&mut data, 0x18, prologue.detach);
        let (strings, buffers) = self.offsets();
        for (i, s) in self.strings.iter().enumerate() {
            data[strings[i]..strings[i] + s.len()].copy_from_slice(s);
        }
        for (i, b) in self.buffers.iter().enumerate() {
            data[buffers[i]..buffers[i] + b.len()].copy_from_slice(b);
        }
        for (i, (func, args)) in self.calls.iter().enumerate() {
            let e = HEADER + ENTRY * i;
            put(&mut data, e, *func);
            for (j, arg) in args.iter().enumerate() {
                let v = match *arg {
                    Arg::Int(v) => v,
                    Arg::Str(k) => base + strings[k] as u64,
                    Arg::Buf(k) => base + buffers[k] as u64,
                };
                put(&mut data, e + 8 + 8 * j, v);
            }
        }
        data
    }

    /// Read the results out of the data after the batch ran.
    pub fn parse(&self, data: &[u8]) -> Result<Output, String> {
        let get = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        if data.len() < self.data_size() {
            return Err("The batch's data is incomplete.".into());
        }
        if get(0x30) != 1 {
            return Err("The game's runtime didn't finish the calls.".into());
        }
        let (_, buffers) = self.offsets();
        Ok(Output {
            results: (0..self.calls.len())
                .map(|i| get(HEADER + ENTRY * i + 0x28))
                .collect(),
            buffers: self
                .buffers
                .iter()
                .enumerate()
                .map(|(i, b)| data[buffers[i]..buffers[i] + b.len().max(8)].to_vec())
                .collect(),
            domain: get(0x20),
        })
    }
}

/// The routine that runs a batch, and the offset of [`collect`]'s code
/// within it. Position-independent.
///
/// [`collect`]: Stub::collect
pub struct Stub {
    pub code: Vec<u8>,
    /// `collect(item, list)`: appends `item` to `list`, laid out as
    /// `{count, capacity, items[capacity]}`. For runtime functions that
    /// report items through a callback.
    pub collect: usize,
}

pub fn stub() -> &'static Stub {
    static STUB: OnceLock<Stub> = OnceLock::new();
    STUB.get_or_init(|| assemble().expect("the batch routine assembles"))
}

fn assemble() -> Result<Stub, iced_x86::IcedError> {
    let mut a = CodeAssembler::new(64)?;
    let mut no_domain = a.create_label();
    let mut no_attach = a.create_label();
    let mut next = a.create_label();
    let mut end = a.create_label();
    let mut no_detach = a.create_label();
    let mut collect = a.create_label();
    let mut full = a.create_label();

    // rcx = data. On entry rsp is 8 past a 16-byte boundary; three pushes
    // and 0x20 bytes of shadow space leave it aligned for calls.
    a.push(rbx)?;
    a.push(rsi)?;
    a.push(rdi)?;
    a.sub(rsp, 0x20)?;
    a.mov(rbx, rcx)?;

    a.mov(rax, qword_ptr(rbx + 0x08))?;
    a.test(rax, rax)?;
    a.jz(no_domain)?;
    a.call(rax)?;
    a.mov(qword_ptr(rbx + 0x20), rax)?;
    a.set_label(&mut no_domain)?;

    a.mov(rax, qword_ptr(rbx + 0x10))?;
    a.test(rax, rax)?;
    a.jz(no_attach)?;
    a.mov(rcx, qword_ptr(rbx + 0x20))?;
    a.call(rax)?;
    a.mov(qword_ptr(rbx + 0x28), rax)?;
    a.set_label(&mut no_attach)?;

    a.mov(rsi, qword_ptr(rbx))?;
    a.lea(rdi, ptr(rbx + HEADER as i32))?;
    a.set_label(&mut next)?;
    a.test(rsi, rsi)?;
    a.jz(end)?;
    a.mov(rax, qword_ptr(rdi))?;
    a.mov(rcx, qword_ptr(rdi + 0x08))?;
    a.mov(rdx, qword_ptr(rdi + 0x10))?;
    a.mov(r8, qword_ptr(rdi + 0x18))?;
    a.mov(r9, qword_ptr(rdi + 0x20))?;
    a.call(rax)?;
    a.mov(qword_ptr(rdi + 0x28), rax)?;
    a.add(rdi, ENTRY as i32)?;
    a.dec(rsi)?;
    a.jmp(next)?;
    a.set_label(&mut end)?;

    a.mov(rax, qword_ptr(rbx + 0x18))?;
    a.test(rax, rax)?;
    a.jz(no_detach)?;
    a.mov(rcx, qword_ptr(rbx + 0x28))?;
    a.call(rax)?;
    a.set_label(&mut no_detach)?;

    a.mov(qword_ptr(rbx + 0x30), 1)?;
    a.add(rsp, 0x20)?;
    a.pop(rdi)?;
    a.pop(rsi)?;
    a.pop(rbx)?;
    a.xor(rax, rax)?;
    a.ret()?;

    // collect(rcx = item, rdx = list)
    a.set_label(&mut collect)?;
    a.mov(rax, qword_ptr(rdx))?;
    a.cmp(rax, qword_ptr(rdx + 0x08))?;
    a.jae(full)?;
    a.mov(qword_ptr(rdx + rax * 8 + 0x10), rcx)?;
    a.inc(rax)?;
    a.mov(qword_ptr(rdx), rax)?;
    a.set_label(&mut full)?;
    a.ret()?;

    let result = a.assemble_options(0, BlockEncoderOptions::RETURN_NEW_INSTRUCTION_OFFSETS)?;
    let collect = result.label_ip(&collect)? as usize;
    Ok(Stub {
        code: result.inner.code_buffer,
        collect,
    })
}

/// Run `batch` in the game, with the routine already written at `code`.
pub fn run(
    exec: &dyn Executor,
    code: u64,
    prologue: Prologue,
    batch: &Batch,
) -> Result<Output, String> {
    let size = batch.data_size();
    let data = exec.alloc(size, false)?;
    let result = (|| {
        exec.write(data, &batch.layout(data, prologue))?;
        exec.run_thread(code, data, TIMEOUT)?;
        let mut out = vec![0u8; size];
        exec.read(data, &mut out)?;
        batch.parse(&out)
    })();
    // After a timeout the thread may still use the data: leave it.
    if !matches!(&result, Err(e) if e.starts_with(TIMED_OUT)) {
        exec.free(data);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code;

    #[test]
    fn the_routine_assembles_to_the_expected_instructions() {
        let s = stub();
        let text: Vec<String> = code::disassemble(&s.code, 0, "x64", 64)
            .iter()
            .map(|i| i.text.clone())
            .collect();
        let joined = text.join("\n");
        assert!(joined.contains("mov rbx,rcx") || joined.contains("mov rbx, rcx"));
        assert!(text.iter().filter(|t| t.starts_with("call rax")).count() >= 4);
        assert!(text.iter().any(|t| t.starts_with("ret")));
        // `collect` starts with reading the count.
        let collect = code::disassemble(&s.code[s.collect..], 0, "x64", 1);
        assert!(collect[0].text.contains("rdx"), "{:?}", collect[0].text);
    }

    #[test]
    fn layout_puts_arguments_strings_and_buffers_in_place() {
        let mut b = Batch::new();
        let name = b.string("Assembly-CSharp");
        let iter = b.buffer(vec![0xAA; 8]);
        b.call(0x1111, &[Arg::Int(7), name, iter]);
        b.call(0x2222, &[name]);
        assert_eq!(b.string("Assembly-CSharp"), name, "strings are shared");
        let base = 0x10_0000;
        let data = b.layout(
            base,
            Prologue {
                domain: 0xD0,
                attach: 0xA0,
                detach: 0xDE,
            },
        );
        let get = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        assert_eq!(get(0), 2);
        assert_eq!((get(8), get(0x10), get(0x18)), (0xD0, 0xA0, 0xDE));
        assert_eq!(get(HEADER), 0x1111);
        assert_eq!(get(HEADER + 8), 7);
        let s = (get(HEADER + 0x10) - base) as usize;
        assert_eq!(&data[s..s + 16], b"Assembly-CSharp\0");
        let buf = (get(HEADER + 0x18) - base) as usize;
        assert_eq!(&data[buf..buf + 8], &[0xAA; 8]);
        assert_eq!(get(HEADER + ENTRY + 8), get(HEADER + 0x10));

        // Not finished: no results.
        assert!(b.parse(&data).is_err());
        let mut done = data.clone();
        done[0x30] = 1;
        done[HEADER + 0x28..HEADER + 0x30].copy_from_slice(&5u64.to_le_bytes());
        let out = b.parse(&done).unwrap();
        assert_eq!(out.results, vec![5, 0]);
        assert_eq!(out.buffers[0], vec![0xAA; 8]);
    }
}
