//! Machine code: disassembly, finding the instruction behind a data
//! breakpoint, and byte signatures that survive game restarts.

use iced_x86::{
    Decoder, DecoderOptions, Formatter, Instruction, InstructionInfoFactory, IntelFormatter,
    OpAccess, OpKind,
};
use serde::Serialize;

use crate::pattern::Pattern;
use crate::value::{format_address, format_hex_bytes};

/// Longest x86 instruction.
pub const MAX_INSTRUCTION: usize = 15;
/// Longest signature [`make_signature`] builds.
pub const MAX_SIGNATURE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Instr {
    pub address: u64,
    pub bytes: Vec<u8>,
    pub text: String,
    /// Writes to memory (other than through the stack pointer alone).
    pub writes_memory: bool,
}

impl Instr {
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// One line: `0x1400 | 29 C8 | sub eax,ecx`.
    pub fn line(&self) -> String {
        format!(
            "{} | {} | {}",
            format_address(self.address),
            format_hex_bytes(&self.bytes),
            self.text
        )
    }
}

fn bitness(arch: &str) -> u32 {
    if arch == "x86" { 32 } else { 64 }
}

struct Disassembler {
    formatter: IntelFormatter,
    info: InstructionInfoFactory,
}

impl Disassembler {
    fn new() -> Self {
        let mut formatter = IntelFormatter::new();
        let o = formatter.options_mut();
        o.set_hex_prefix("0x");
        o.set_hex_suffix("");
        o.set_space_after_operand_separator(true);
        Disassembler {
            formatter,
            info: InstructionInfoFactory::new(),
        }
    }

    fn describe(&mut self, instr: &Instruction, bytes: &[u8]) -> Instr {
        let mut text = String::new();
        if instr.is_invalid() {
            text.push_str("(bad)");
        } else {
            self.formatter.format(instr, &mut text);
        }
        let writes_memory = !instr.is_invalid()
            && self.info.info(instr).used_memory().iter().any(|m| {
                matches!(
                    m.access(),
                    OpAccess::Write
                        | OpAccess::ReadWrite
                        | OpAccess::CondWrite
                        | OpAccess::ReadCondWrite
                )
            });
        Instr {
            address: instr.ip(),
            bytes: bytes.to_vec(),
            text,
            writes_memory,
        }
    }
}

/// Disassemble up to `max` instructions of `code`, which starts at `ip`.
pub fn disassemble(code: &[u8], ip: u64, arch: &str, max: usize) -> Vec<Instr> {
    let mut d = Disassembler::new();
    let mut decoder = Decoder::with_ip(bitness(arch), code, ip, DecoderOptions::NONE);
    let mut out = Vec::new();
    let mut instr = Instruction::default();
    while decoder.can_decode() && out.len() < max {
        let start = (decoder.ip() - ip) as usize;
        decoder.decode_out(&mut instr);
        let end = start + instr.len();
        if end > code.len() {
            break;
        }
        out.push(d.describe(&instr, &code[start..end]));
    }
    out
}

/// A data breakpoint fires after the writing instruction ran, with the
/// instruction pointer at `next_ip`. `before` holds the bytes just before
/// `next_ip` (up to [`MAX_INSTRUCTION`]). Returns the instruction that most
/// likely did the write: one that ends exactly at `next_ip` and writes
/// memory, preferring the longest such decoding.
pub fn writer_before(before: &[u8], next_ip: u64, arch: &str) -> Option<Instr> {
    let mut d = Disassembler::new();
    let mut best: Option<Instr> = None;
    for len in 1..=before.len().min(MAX_INSTRUCTION) {
        let start = before.len() - len;
        let ip = next_ip - len as u64;
        let mut decoder =
            Decoder::with_ip(bitness(arch), &before[start..], ip, DecoderOptions::NONE);
        let instr = decoder.decode();
        if instr.is_invalid() || instr.len() != len {
            continue;
        }
        let found = d.describe(&instr, &before[start..]);
        if found.writes_memory && best.as_ref().is_none_or(|b| found.len() > b.len()) {
            best = Some(found);
        }
    }
    best
}

/// Bytes of one instruction with the parts that change between runs
/// (RIP-relative displacements, branch offsets, 64-bit immediates) wild.
fn stable_bytes(decoder: &Decoder<'_>, instr: &Instruction, bytes: &[u8]) -> Vec<Option<u8>> {
    let mut out: Vec<Option<u8>> = bytes.iter().map(|&b| Some(b)).collect();
    let offsets = decoder.get_constant_offsets(instr);
    let mut blank = |at: usize, size: usize| {
        for b in out.iter_mut().skip(at).take(size) {
            *b = None;
        }
    };
    if instr.is_ip_rel_memory_operand() && offsets.has_displacement() {
        blank(offsets.displacement_offset(), offsets.displacement_size());
    }
    let branch = (0..instr.op_count()).any(|i| {
        matches!(
            instr.op_kind(i),
            OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64
        )
    });
    let absolute = (0..instr.op_count()).any(|i| instr.op_kind(i) == OpKind::Immediate64);
    if (branch || absolute) && offsets.has_immediate() {
        blank(offsets.immediate_offset(), offsets.immediate_size());
    }
    // Absolute addresses in 32-bit code: displacement-only memory operands.
    if decoder.bitness() == 32
        && offsets.has_displacement()
        && offsets.displacement_size() == 4
        && instr.memory_base() == iced_x86::Register::None
    {
        blank(offsets.displacement_offset(), offsets.displacement_size());
    }
    out
}

/// Whole instructions from `code`'s start (address `ip`), up to `max`
/// bytes, with the parts that change between builds and runs wild, as
/// [`make_signature`] makes them. `None` if the code doesn't decode.
pub fn stable_code(code: &[u8], ip: u64, arch: &str, max: usize) -> Option<Vec<Option<u8>>> {
    let mut decoder = Decoder::with_ip(bitness(arch), code, ip, DecoderOptions::NONE);
    let mut out: Vec<Option<u8>> = Vec::new();
    let mut instr = Instruction::default();
    while decoder.can_decode() && out.len() < max {
        let start = (decoder.ip() - ip) as usize;
        decoder.decode_out(&mut instr);
        let end = start + instr.len();
        if instr.is_invalid() || end > code.len() {
            break;
        }
        out.extend(stable_bytes(&decoder, &instr, &code[start..end]));
    }
    (!out.is_empty()).then_some(out)
}

/// The shape of exactly the instructions in `code`: their bytes with the
/// moving parts wild. `None` unless `code` decodes to whole instructions.
pub fn instruction_shape(code: &[u8], ip: u64, arch: &str) -> Option<Vec<Option<u8>>> {
    stable_code(code, ip, arch, code.len()).filter(|s| s.len() == code.len())
}

pub(crate) fn pattern_text(bytes: &[Option<u8>]) -> String {
    bytes
        .iter()
        .map(|b| b.map_or("??".to_string(), |b| format!("{b:02X}")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A signature for the code at `code`'s start (address `ip`): whole
/// instructions are added until `count` says the pattern matches exactly
/// once. `count` searches the module the code lives in.
pub fn make_signature(
    code: &[u8],
    ip: u64,
    arch: &str,
    mut count: impl FnMut(&Pattern) -> Result<usize, String>,
) -> Result<String, String> {
    let mut decoder = Decoder::with_ip(bitness(arch), code, ip, DecoderOptions::NONE);
    let mut sig: Vec<Option<u8>> = Vec::new();
    let mut instr = Instruction::default();
    while decoder.can_decode() && sig.len() < MAX_SIGNATURE {
        let start = (decoder.ip() - ip) as usize;
        decoder.decode_out(&mut instr);
        if instr.is_invalid() {
            return Err(format!(
                "The bytes at {} aren't valid code, so no signature can be made there.",
                format_address(instr.ip())
            ));
        }
        let end = start + instr.len();
        if end > code.len() {
            break;
        }
        sig.extend(stable_bytes(&decoder, &instr, &code[start..end]));
        if sig.len() < 5 || sig.iter().flatten().count() < 3 {
            continue;
        }
        let text = pattern_text(&sig);
        let pattern = Pattern::parse(&text)?;
        match count(&pattern)? {
            0 => {
                return Err(
                    "The signature matched nothing; the code may have changed while scanning."
                        .into(),
                );
            }
            1 => return Ok(text),
            _ => {}
        }
    }
    Err(format!(
        "The code at {} isn't unique within {MAX_SIGNATURE} bytes, so it can't be found again reliably.",
        format_address(ip)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // sub [rcx+0x10], eax ; mov rax, [rip+0x1234] ; call +0x100 ; ret
    const CODE: [u8; 17] = [
        0x29, 0x41, 0x10, // sub [rcx+0x10], eax
        0x48, 0x8B, 0x05, 0x34, 0x12, 0x00, 0x00, // mov rax, [rip+0x1234]
        0xE8, 0x00, 0x01, 0x00, 0x00, // call rel32
        0xC3, // ret
        0x90,
    ];

    #[test]
    fn disassembles_and_flags_writes() {
        let out = disassemble(&CODE, 0x1000, "x64", 10);
        assert_eq!(out[0].text, "sub [rcx+0x10], eax");
        assert!(out[0].writes_memory);
        assert!(!out[1].writes_memory);
        assert_eq!(out[1].address, 0x1003);
        assert!(out[2].text.starts_with("call"));
        assert_eq!(out[3].text, "ret");
        assert_eq!(out[0].line(), "0x1000 | 29 41 10 | sub [rcx+0x10], eax");
    }

    #[test]
    fn finds_the_writer_before_the_breakpoint() {
        // Bytes before the writer are junk that must not confuse it.
        let mut before = vec![0x90, 0x48, 0x89];
        before.extend_from_slice(&CODE[..3]);
        let w = writer_before(&before, 0x2003, "x64").unwrap();
        assert_eq!(w.address, 0x2000);
        assert_eq!(w.text, "sub [rcx+0x10], eax");
    }

    #[test]
    fn no_writer_when_nothing_writes() {
        assert!(writer_before(&[0x90, 0x90, 0xC3], 0x10, "x64").is_none());
    }

    #[test]
    fn signature_blanks_moving_parts_and_grows_until_unique() {
        let mut calls = 0;
        let sig = make_signature(&CODE, 0x1000, "x64", |p| {
            calls += 1;
            // Pretend the first 3 bytes alone appear twice in the module.
            Ok(if p.len() <= 3 { 2 } else { 1 })
        })
        .unwrap();
        assert_eq!(sig, "29 41 10 48 8B 05 ?? ?? ?? ??");
        assert_eq!(calls, 1);
    }

    #[test]
    fn signature_gives_up_when_never_unique() {
        let err = make_signature(&CODE, 0x1000, "x64", |_| Ok(3)).unwrap_err();
        assert!(err.contains("isn't unique"), "{err}");
    }

    #[test]
    fn stable_code_and_shapes() {
        let s = stable_code(&CODE, 0x1000, "x64", 64).unwrap();
        assert_eq!(
            pattern_text(&s),
            "29 41 10 48 8B 05 ?? ?? ?? ?? E8 ?? ?? ?? ?? C3 90"
        );
        // Stops after the instruction that reaches `max`.
        assert_eq!(stable_code(&CODE, 0x1000, "x64", 4).unwrap().len(), 10);
        assert_eq!(
            instruction_shape(&CODE[..3], 0x1000, "x64").unwrap().len(),
            3
        );
        // Half an instruction has no shape.
        assert!(instruction_shape(&CODE[..5], 0x1000, "x64").is_none());
        // NOPs have no moving parts; a call does.
        assert!(
            instruction_shape(&[0x90; 3], 0, "x64")
                .unwrap()
                .iter()
                .all(Option::is_some)
        );
        assert!(
            instruction_shape(&CODE[10..15], 0, "x64")
                .unwrap()
                .iter()
                .any(Option::is_none)
        );
    }

    #[test]
    fn branch_offsets_are_wild() {
        // Needs three fixed bytes, so it takes the `nop` after `ret` too.
        let sig = make_signature(&CODE[10..], 0x100A, "x64", |_| Ok(1)).unwrap();
        assert_eq!(sig, "E8 ?? ?? ?? ?? C3 90");
    }
}
