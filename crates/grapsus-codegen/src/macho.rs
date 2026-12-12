//! Writes machine code as a Mach-O object file (`MH_OBJECT`) for arm64 macOS.
//!
//! The file holds one `__TEXT,__text` section with all the code, a symbol for each function,
//! an undefined symbol for each foreign function, and a relocation for each call to one. The
//! system linker does the rest.

use crate::arm64::Code;

const MH_MAGIC_64: u32 = 0xFEED_FACF;
const CPU_TYPE_ARM64: u32 = 0x0100_000C;
const MH_OBJECT: u32 = 1;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xB;
const LC_BUILD_VERSION: u32 = 0x32;
const PLATFORM_MACOS: u32 = 1;
/// macOS 11.0, the first release for Apple silicon and the minimum `rustc` targets.
const MIN_MACOS: u32 = 11 << 16;
const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x0000_0400;
const N_EXT: u8 = 0x01;
const N_SECT: u8 = 0x0E;
const ARM64_RELOC_BRANCH26: u32 = 2;

const HEADER_SIZE: u32 = 32;
const SEGMENT_SIZE: u32 = 72;
const SECTION_SIZE: u32 = 80;
const BUILD_VERSION_SIZE: u32 = 24;
const SYMTAB_SIZE: u32 = 24;
const DYSYMTAB_SIZE: u32 = 80;
const RELOCATION_SIZE: u32 = 8;
const NLIST_SIZE: u32 = 16;

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    /// A name in a fixed 16-byte field, padded with zeros.
    fn name16(&mut self, name: &str) {
        let mut field = [0u8; 16];
        field[..name.len()].copy_from_slice(name.as_bytes());
        self.0.extend_from_slice(&field);
    }

    fn zeros(&mut self, count: usize) {
        self.0.resize(self.0.len() + count, 0);
    }
}

pub(crate) fn object_file(code: &Code) -> Vec<u8> {
    // Symbols, in the three groups the file format wants in this order: private to the file,
    // defined and visible to other files, and undefined.
    let private = code.functions.iter().filter(|symbol| !symbol.exported);
    let exported = code.functions.iter().filter(|symbol| symbol.exported);
    let mut undefined: Vec<&str> = code.foreign_calls.iter().map(|(_, name)| name.as_str()).collect();
    undefined.sort_unstable();
    undefined.dedup();

    let mut strings = vec![0u8]; // Offset 0 is the empty name.
    let mut intern = |name: &str| {
        let offset = strings.len() as u32;
        strings.extend_from_slice(name.as_bytes());
        strings.push(0);
        offset
    };
    // (name offset, type, section, address)
    let mut symbols: Vec<(u32, u8, u8, u64)> = Vec::new();
    for symbol in private.clone() {
        symbols.push((intern(&symbol.name), N_SECT, 1, u64::from(symbol.offset)));
    }
    let private_count = symbols.len() as u32;
    for symbol in exported {
        symbols.push((intern(&symbol.name), N_SECT | N_EXT, 1, u64::from(symbol.offset)));
    }
    let defined_count = symbols.len() as u32;
    for name in &undefined {
        symbols.push((intern(name), N_EXT, 0, 0));
    }
    while strings.len() % 8 != 0 {
        strings.push(0);
    }

    let text_size = code.bytes.len() as u32;
    let commands_size = SEGMENT_SIZE + SECTION_SIZE + BUILD_VERSION_SIZE + SYMTAB_SIZE + DYSYMTAB_SIZE;
    let text_offset = HEADER_SIZE + commands_size;
    let relocations_offset = (text_offset + text_size).next_multiple_of(8);
    let relocation_count = code.foreign_calls.len() as u32;
    let symbols_offset = relocations_offset + relocation_count * RELOCATION_SIZE;
    let strings_offset = symbols_offset + symbols.len() as u32 * NLIST_SIZE;

    let mut out = Writer(Vec::new());
    // Header.
    out.u32(MH_MAGIC_64);
    out.u32(CPU_TYPE_ARM64);
    out.u32(0); // CPU subtype: all arm64
    out.u32(MH_OBJECT);
    out.u32(4); // number of load commands
    out.u32(commands_size);
    // No flags. In particular not "subsections via symbols": calls between functions in this
    // file are already resolved, so the linker must keep the section in one piece.
    out.u32(0);
    out.u32(0); // reserved

    // The one segment an object file has, holding the one section.
    out.u32(LC_SEGMENT_64);
    out.u32(SEGMENT_SIZE + SECTION_SIZE);
    out.name16("");
    out.u64(0); // address
    out.u64(u64::from(text_size));
    out.u64(u64::from(text_offset));
    out.u64(u64::from(text_size));
    out.u32(7); // maximum protection: read, write, execute
    out.u32(7); // initial protection
    out.u32(1); // number of sections
    out.u32(0); // flags
    out.name16("__text");
    out.name16("__TEXT");
    out.u64(0); // address
    out.u64(u64::from(text_size));
    out.u32(text_offset);
    out.u32(2); // alignment: 2^2, the size of an instruction
    out.u32(if relocation_count == 0 {
        0
    } else {
        relocations_offset
    });
    out.u32(relocation_count);
    out.u32(S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS);
    out.u32(0); // reserved
    out.u32(0);
    out.u32(0);

    out.u32(LC_BUILD_VERSION);
    out.u32(BUILD_VERSION_SIZE);
    out.u32(PLATFORM_MACOS);
    out.u32(MIN_MACOS);
    out.u32(0); // SDK version: not built against one
    out.u32(0); // number of tool entries

    out.u32(LC_SYMTAB);
    out.u32(SYMTAB_SIZE);
    out.u32(symbols_offset);
    out.u32(symbols.len() as u32);
    out.u32(strings_offset);
    out.u32(strings.len() as u32);

    out.u32(LC_DYSYMTAB);
    out.u32(DYSYMTAB_SIZE);
    out.u32(0); // first private symbol
    out.u32(private_count);
    out.u32(private_count); // first exported symbol
    out.u32(defined_count - private_count);
    out.u32(defined_count); // first undefined symbol
    out.u32(undefined.len() as u32);
    out.zeros(12 * 4); // tables an object file like this does not have

    debug_assert_eq!(out.0.len() as u32, text_offset);
    out.0.extend_from_slice(&code.bytes);
    out.zeros((relocations_offset - text_offset - text_size) as usize);

    for (address, name) in &code.foreign_calls {
        let index = undefined
            .binary_search(&name.as_str())
            .expect("every called name is in the list");
        let symbol = defined_count + index as u32;
        out.u32(*address);
        // Symbol number in the low 24 bits, then: relative to the instruction (1 bit), length
        // 4 bytes (2 bits holding 2), refers to a symbol (1 bit), kind (4 bits).
        out.u32(symbol | (1 << 24) | (2 << 25) | (1 << 27) | (ARM64_RELOC_BRANCH26 << 28));
    }

    for (name, kind, section, address) in symbols {
        out.u32(name);
        out.u8(kind);
        out.u8(section);
        out.u16(0);
        out.u64(address);
    }
    out.0.extend_from_slice(&strings);
    out.0
}
