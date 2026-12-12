//! arm64 code for the intermediate form.
//!
//! The scheme is the simplest that is correct. Every local lives in an 8-byte stack slot, which
//! it shares with other locals that are never in use at the same time (see `slots`). A
//! statement loads its operands into scratch registers, computes, and stores the result. Nothing
//! is kept in a register between statements, so there is nothing to allocate or spill.
//!
//! A value in a register or slot is always held in *canonical* form: extended to 64 bits
//! according to its type (sign-extended if signed, zero-extended if not, 0 or 1 for `bool`).
//! Every operation takes canonical inputs and leaves a canonical result. That is what lets
//! 64-bit instructions implement narrower types, and what makes comparisons and division come
//! out right without knowing the width.
//!
//! Calling convention: the C one for arm64 macOS, for Grapsus's own functions too. The first
//! eight arguments go in `x0` to `x7` and the result comes back in `x0`. Canonical form meets
//! the platform's rule that the caller extends narrow arguments. Results from foreign functions
//! are extended again on return, since their upper bits are not promised.

use grapsus_ir::{
    BinOp, BlockId, Body, Function, IntTy, Local, Operand, Program, Role, Rvalue, Stmt, Term, Ty, UnOp,
};

/// The machine code of a program and what the object file has to say about it.
pub(crate) struct Code {
    pub bytes: Vec<u8>,
    /// Where each defined function starts, with its name, and whether other files may see it.
    pub functions: Vec<Symbol>,
    /// Calls to functions defined elsewhere: where the `bl` is and which C name it calls.
    pub foreign_calls: Vec<(u32, String)>,
}

pub(crate) struct Symbol {
    pub name: String,
    pub offset: u32,
    pub exported: bool,
}

/// A function needs more stack than this code generator can address.
#[derive(Debug)]
pub struct TooLarge {
    /// The function's name.
    pub function: String,
}

// Registers. x9 to x12 are scratch registers that calls may clobber and nothing else uses.
const LHS: u32 = 9;
const RHS: u32 = 10;
const TMP: u32 = 11;
const TMP2: u32 = 12;
const ZR: u32 = 31;
const SP: u32 = 31;

// Condition codes.
const EQ: u32 = 0;
const NE: u32 = 1;
const HS: u32 = 2;
const LO: u32 = 3;
const VC: u32 = 7;
const HI: u32 = 8;
const LS: u32 = 9;
const GE: u32 = 10;
const LT: u32 = 11;
const GT: u32 = 12;
const LE: u32 = 13;

/// The largest offset `ldr`/`str` can reach from the stack pointer, which bounds the frame.
const MAX_FRAME: u32 = 32760;

pub(crate) fn generate(program: &Program) -> Result<Code, TooLarge> {
    let mut code = Code {
        bytes: Vec::new(),
        functions: Vec::new(),
        foreign_calls: Vec::new(),
    };
    let mut starts = vec![None; program.fns.len()];
    // Calls between functions of this program, patched once every function has an address.
    let mut local_calls: Vec<(u32, usize)> = Vec::new();

    for (index, function) in program.fns.iter().enumerate() {
        let Function::Local(body) = function else { continue };
        let offset = code.bytes.len() as u32;
        starts[index] = Some(offset);
        let exported = body.role == Role::Main;
        // C names carry a leading underscore on this platform. Other functions get a name that
        // no C symbol can have, so they cannot collide with one.
        let name = if exported {
            format!("_{}", body.name)
        } else {
            format!("_grapsus.{}", body.name)
        };
        code.functions.push(Symbol {
            name,
            offset,
            exported,
        });
        FunctionCode {
            program,
            body,
            code: &mut code,
            local_calls: &mut local_calls,
            block_starts: Vec::new(),
            slots: Vec::new(),
            jumps: Vec::new(),
            panics: Vec::new(),
        }
        .generate()?;
    }

    for (at, callee) in local_calls {
        let target = starts[callee].expect("a called local function was generated");
        patch_branch26(&mut code.bytes, at, target);
    }
    Ok(code)
}

struct FunctionCode<'a> {
    program: &'a Program,
    body: &'a Body,
    code: &'a mut Code,
    local_calls: &'a mut Vec<(u32, usize)>,
    /// The stack slot of each local; see [`crate::slots`].
    slots: Vec<Option<u32>>,
    /// Where each block starts, once it has been emitted.
    block_starts: Vec<Option<u32>>,
    /// `b` instructions waiting for their block's address.
    jumps: Vec<(u32, BlockId)>,
    /// `b` instructions that go to the panic code at the end of the function.
    panics: Vec<u32>,
}

impl FunctionCode<'_> {
    fn generate(mut self) -> Result<(), TooLarge> {
        let reachable = self.body.reachable();
        let slots = crate::slots::assign(self.body, &reachable);
        self.slots = slots.of_local;
        let frame = slots.count.saturating_mul(8).next_multiple_of(16);
        if frame > MAX_FRAME {
            return Err(TooLarge {
                function: self.body.name.clone(),
            });
        }

        // Prologue: save the frame pointer and return address, make room for the locals, and
        // move the arguments from their registers into their slots.
        self.emit(0xA9BF_7BFD); // stp x29, x30, [sp, #-16]!
        self.emit(0x9100_03FD); // mov x29, sp
        self.adjust_sp(frame, true);
        for (register, param) in self.body.params.iter().enumerate() {
            self.store(register as u32, *param);
        }

        self.block_starts = vec![None; self.body.blocks.len()];
        for (index, block) in self.body.blocks.iter().enumerate() {
            if !reachable[index] {
                continue;
            }
            self.block_starts[index] = Some(self.here());
            for stmt in &block.stmts {
                self.stmt(stmt);
            }
            self.term(&block.term, frame);
        }

        // Every failed check jumps here: call the panic handler, which does not return. Its
        // one argument is a reference the handler is not allowed to look at, so any value does.
        let panic = self.here();
        self.load_const(0, 0);
        self.call(self.program.panic_handler);
        self.emit(0xD420_0020); // brk #1

        for (at, block) in std::mem::take(&mut self.jumps) {
            let target = self.block_starts[block.0 as usize].expect("a jump goes to a reachable block");
            patch_branch26(&mut self.code.bytes, at, target);
        }
        for at in std::mem::take(&mut self.panics) {
            patch_branch26(&mut self.code.bytes, at, panic);
        }
        Ok(())
    }

    // Emitting instructions.

    fn here(&self) -> u32 {
        self.code.bytes.len() as u32
    }

    fn emit(&mut self, instruction: u32) {
        self.code.bytes.extend_from_slice(&instruction.to_le_bytes());
    }

    /// `sub sp, sp, #bytes` or `add sp, sp, #bytes`.
    fn adjust_sp(&mut self, bytes: u32, down: bool) {
        let base = if down { 0xD100_03FF } else { 0x9100_03FF };
        let (low, high) = (bytes & 0xFFF, bytes >> 12);
        if low != 0 {
            self.emit(base | (low << 10));
        }
        if high != 0 {
            // The same instruction with its immediate shifted left by 12.
            self.emit(base | (1 << 22) | (high << 10));
        }
    }

    /// The 8-byte slot a local lives in, counted from the stack pointer.
    fn slot_index(&self, local: Local) -> u32 {
        self.slots[local.0 as usize].expect("code that runs only touches locals that have a slot")
    }

    fn load(&mut self, register: u32, local: Local) {
        self.emit(0xF940_0000 | (self.slot_index(local) << 10) | (SP << 5) | register); // ldr
    }

    fn store(&mut self, register: u32, local: Local) {
        self.emit(0xF900_0000 | (self.slot_index(local) << 10) | (SP << 5) | register); // str
    }

    /// Loads a 64-bit constant with `movz` and as many `movk` as it has non-zero 16-bit pieces.
    fn load_const(&mut self, register: u32, value: u64) {
        let mut first = true;
        for piece in 0..4 {
            let bits = ((value >> (piece * 16)) & 0xFFFF) as u32;
            if bits == 0 {
                continue;
            }
            let opcode = if first { 0xD280_0000 } else { 0xF280_0000 }; // movz, movk
            self.emit(opcode | (piece << 21) | (bits << 5) | register);
            first = false;
        }
        if first {
            self.emit(0xD280_0000 | register); // movz register, #0
        }
    }

    fn operand(&mut self, register: u32, operand: Operand) {
        match operand {
            Operand::Local(local) => self.load(register, local),
            Operand::Const(value) => self.load_const(register, value),
            // Only where a value of type `!` would be, which never runs.
            Operand::Unit => self.load_const(register, 0),
        }
    }

    fn mov(&mut self, dest: u32, source: u32) {
        self.emit(0xAA00_03E0 | (source << 16) | dest); // orr dest, xzr, source
    }

    /// `cmp a, b`.
    fn cmp(&mut self, a: u32, b: u32) {
        self.emit(0xEB00_0000 | (b << 16) | (a << 5) | ZR); // subs xzr, a, b
    }

    /// `register = condition ? 1 : 0`.
    fn cset(&mut self, register: u32, condition: u32) {
        // csinc register, xzr, xzr, <inverted condition>
        self.emit(0x9A9F_07E0 | ((condition ^ 1) << 12) | register);
    }

    /// Continues with the next instruction if `condition` holds, and panics otherwise.
    fn panic_unless(&mut self, condition: u32) {
        self.emit(0x5400_0000 | (2 << 5) | condition); // b.<condition> over the next instruction
        self.panics.push(self.here());
        self.emit(0x1400_0000); // b <panic>, patched later
    }

    /// Puts a register back into canonical form for `ty` after an operation that may have left
    /// bits outside the type's width.
    fn canonicalize(&mut self, register: u32, ty: Ty) {
        let r = register;
        let int = match ty {
            Ty::Int(int) => int,
            // A C `bool` is 0 or 1 in its low byte and the rest of the register is not promised.
            // Grapsus's own operations never leave anything else there, so this only matters
            // for what a foreign function returns.
            Ty::Bool => IntTy::U8,
            Ty::Unit | Ty::Never | Ty::Struct(_) | Ty::Enum(_) => return,
        };
        match int {
            IntTy::I8 => self.emit(0x9340_1C00 | (r << 5) | r),  // sxtb
            IntTy::I16 => self.emit(0x9340_3C00 | (r << 5) | r), // sxth
            IntTy::I32 => self.emit(0x9340_7C00 | (r << 5) | r), // sxtw
            IntTy::U8 => self.emit(0x5300_1C00 | (r << 5) | r),  // uxtb
            IntTy::U16 => self.emit(0x5300_3C00 | (r << 5) | r), // uxth
            IntTy::U32 => self.emit(0x2A00_03E0 | (r << 16) | r), // mov w, w
            IntTy::I64 | IntTy::U64 | IntTy::Isize | IntTy::Usize => {}
        }
    }

    // Statements.

    fn stmt(&mut self, stmt: &Stmt) {
        match &stmt.value {
            Rvalue::Use(operand) => self.operand(LHS, *operand),
            Rvalue::Cast { to, arg, .. } => {
                // Canonical form already widens by the source's signedness. Cutting to the
                // target's width and extending by the target's signedness is the rest.
                self.operand(LHS, *arg);
                self.canonicalize(LHS, *to);
            }
            Rvalue::Unary { op, ty, arg } => {
                self.operand(LHS, *arg);
                self.unary(*op, *ty);
            }
            Rvalue::Binary { op, ty, lhs, rhs, .. } => {
                self.operand(LHS, *lhs);
                self.operand(RHS, *rhs);
                self.binary(*op, *ty);
            }
        }
        self.store(LHS, stmt.dest);
    }

    /// The smallest value of a signed type, in canonical form.
    fn min_value(int: IntTy) -> u64 {
        u64::MAX << (int.bits() - 1)
    }

    fn unary(&mut self, op: UnOp, ty: Ty) {
        match (op, ty) {
            (UnOp::Neg, Ty::Int(int)) => {
                // The one value with no negative: the minimum.
                self.load_const(TMP, Self::min_value(int));
                self.cmp(LHS, TMP);
                self.panic_unless(NE);
                self.emit(0xCB00_03E0 | (LHS << 16) | LHS); // neg
            }
            (UnOp::Not, Ty::Bool) => self.emit(0xD240_0000 | (LHS << 5) | LHS), // eor #1
            (UnOp::Not, Ty::Int(_)) => {
                self.emit(0xAA20_03E0 | (LHS << 16) | LHS); // mvn
                self.canonicalize(LHS, ty);
            }
            _ => unreachable!("the checker only allows `-` on integers and `!` on integers and `bool`"),
        }
    }

    /// `LHS = LHS op RHS` for operands of type `ty`.
    fn binary(&mut self, op: BinOp, ty: Ty) {
        let int = match ty {
            Ty::Int(int) => Some(int),
            _ => None,
        };
        let signed = int.is_some_and(IntTy::is_signed);
        let rrr = |opcode: u32, dest: u32, a: u32, b: u32| opcode | (b << 16) | (a << 5) | dest;
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul => {
                let int = int.expect("arithmetic is on integers");
                if int.bits() < 64 {
                    // The exact result fits in 64 bits. It overflowed the type exactly when
                    // putting it in canonical form changes it.
                    let opcode = match op {
                        BinOp::Add => 0x8B00_0000,
                        BinOp::Sub => 0xCB00_0000,
                        _ => 0x9B00_7C00, // mul
                    };
                    self.emit(rrr(opcode, LHS, LHS, RHS));
                    self.mov(TMP, LHS);
                    self.canonicalize(LHS, ty);
                    self.cmp(LHS, TMP);
                    self.panic_unless(EQ);
                } else if op == BinOp::Mul {
                    // The product is 128 bits: `mul` gives the low half, `mulh` the high half.
                    self.emit(rrr(0x9B00_7C00, TMP, LHS, RHS)); // mul
                    if signed {
                        // It fits if the high half is just the sign of the low half.
                        self.emit(rrr(0x9B40_7C00, TMP2, LHS, RHS)); // smulh
                        self.emit(0xEB80_0000 | (TMP << 16) | (63 << 10) | (TMP2 << 5) | ZR); // cmp TMP2, TMP, asr #63
                        self.panic_unless(EQ);
                    } else {
                        self.emit(rrr(0x9BC0_7C00, TMP2, LHS, RHS)); // umulh
                        self.cmp(TMP2, ZR);
                        self.panic_unless(EQ);
                    }
                    self.mov(LHS, TMP);
                } else {
                    // The flags of a 64-bit add or subtract say whether it overflowed: V for
                    // signed, carry for unsigned (set after an add that wrapped, clear after a
                    // subtract that borrowed).
                    let opcode = if op == BinOp::Add {
                        0xAB00_0000
                    } else {
                        0xEB00_0000
                    }; // adds, subs
                    self.emit(rrr(opcode, LHS, LHS, RHS));
                    let fine = match (signed, op) {
                        (true, _) => VC,
                        (false, BinOp::Add) => LO,
                        (false, _) => HS,
                    };
                    self.panic_unless(fine);
                }
            }
            BinOp::Div | BinOp::Rem => {
                let int = int.expect("division is on integers");
                self.cmp(RHS, ZR);
                self.panic_unless(NE);
                if signed {
                    // The minimum divided by -1 does not fit. Fine unless both hold.
                    self.load_const(TMP, Self::min_value(int));
                    self.cmp(LHS, TMP);
                    self.emit(0x5400_0000 | (4 << 5) | NE); // b.ne past the check
                    self.emit(0xB100_041F | (RHS << 5)); // cmn RHS, #1
                    self.panic_unless(NE);
                }
                let divide = if signed { 0x9AC0_0C00 } else { 0x9AC0_0800 }; // sdiv, udiv
                self.emit(rrr(divide, TMP, LHS, RHS));
                if op == BinOp::Div {
                    self.mov(LHS, TMP);
                } else {
                    // msub LHS, TMP, RHS, LHS: LHS - quotient * RHS
                    self.emit(0x9B00_8000 | (RHS << 16) | (LHS << 10) | (TMP << 5) | LHS);
                }
            }
            BinOp::Shl | BinOp::Shr => {
                let int = int.expect("shifts are on integers");
                // The amount is canonical for its own type, so a negative one reads as huge.
                self.emit(0xF100_001F | (int.bits() << 10) | (RHS << 5)); // cmp RHS, #bits
                self.panic_unless(LO);
                let opcode = match (op, signed) {
                    (BinOp::Shl, _) => 0x9AC0_2000, // lslv
                    (_, true) => 0x9AC0_2800,       // asrv
                    (_, false) => 0x9AC0_2400,      // lsrv
                };
                self.emit(rrr(opcode, LHS, LHS, RHS));
                self.canonicalize(LHS, ty);
            }
            BinOp::BitAnd => self.emit(rrr(0x8A00_0000, LHS, LHS, RHS)),
            BinOp::BitOr => self.emit(rrr(0xAA00_0000, LHS, LHS, RHS)),
            BinOp::BitXor => self.emit(rrr(0xCA00_0000, LHS, LHS, RHS)),
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                self.cmp(LHS, RHS);
                let condition = match (op, signed) {
                    (BinOp::Eq, _) => EQ,
                    (BinOp::Ne, _) => NE,
                    (BinOp::Lt, true) => LT,
                    (BinOp::Lt, false) => LO,
                    (BinOp::Le, true) => LE,
                    (BinOp::Le, false) => LS,
                    (BinOp::Gt, true) => GT,
                    (BinOp::Gt, false) => HI,
                    (BinOp::Ge, true) => GE,
                    (BinOp::Ge, false) => HS,
                    _ => unreachable!("this arm only sees comparisons"),
                };
                self.cset(LHS, condition);
            }
            BinOp::And | BinOp::Or => unreachable!("`&&` and `||` are control flow, not operations"),
        }
    }

    // Terminators.

    fn jump(&mut self, block: BlockId) {
        self.jumps.push((self.here(), block));
        self.emit(0x1400_0000); // b, patched later
    }

    /// `bl` to a function of the program or to a foreign one.
    fn call(&mut self, callee: usize) {
        match &self.program.fns[callee] {
            Function::Local(_) => self.local_calls.push((self.here(), callee)),
            Function::Foreign { name } => self.code.foreign_calls.push((self.here(), format!("_{name}"))),
        }
        self.emit(0x9400_0000); // bl, patched later or by the linker
    }

    fn term(&mut self, term: &Term, frame: u32) {
        match term {
            Term::Goto(block) => self.jump(*block),
            Term::Branch {
                cond,
                then,
                otherwise,
            } => {
                self.operand(LHS, *cond);
                self.emit(0xB400_0000 | (2 << 5) | LHS); // cbz LHS, over the next instruction
                self.jump(*then);
                self.jump(*otherwise);
            }
            Term::Return(values) => {
                // Grapsus's own convention for a struct: one register per scalar, x0 to x7, the
                // way C returns a single integer in x0. C functions never return structs.
                for (register, value) in values.iter().enumerate() {
                    self.operand(register as u32, *value);
                }
                self.adjust_sp(frame, false);
                self.emit(0xA8C1_7BFD); // ldp x29, x30, [sp], #16
                self.emit(0xD65F_03C0); // ret
            }
            Term::Call {
                callee,
                args,
                dest,
                next,
            } => {
                for (register, arg) in args.iter().enumerate() {
                    self.operand(register as u32, *arg);
                }
                self.call(*callee);
                for (register, dest) in dest.iter().enumerate() {
                    self.mov(LHS, register as u32);
                    self.canonicalize(LHS, self.body.locals[dest.0 as usize]);
                    self.store(LHS, *dest);
                }
                match next {
                    Some(next) => self.jump(*next),
                    None => self.emit(0xD420_0020), // brk #1: the callee does not return
                }
            }
            Term::Unreachable => self.emit(0xD420_0020), // brk #1
        }
    }
}

/// Fills in the target of a `b` or `bl` at `at`.
fn patch_branch26(bytes: &mut [u8], at: u32, target: u32) {
    let at = at as usize;
    let words = (target as i64 - at as i64) / 4;
    assert!(
        (-(1 << 25)..(1 << 25)).contains(&words),
        "a branch within one program is under 128 MiB"
    );
    let mut instruction = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
    instruction |= (words as u32) & 0x03FF_FFFF;
    bytes[at..at + 4].copy_from_slice(&instruction.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use grapsus_ir::Block;

    fn instructions(code: &Code) -> Vec<u32> {
        code.bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect()
    }

    fn function(role: Role, locals: Vec<Ty>, term: Term) -> Function {
        let blocks = vec![
            Block {
                stmts: Vec::new(),
                term,
            },
            Block {
                stmts: Vec::new(),
                term: Term::Return(Vec::new()),
            },
        ];
        Function::Local(Body {
            name: "f".to_string(),
            role,
            params: Vec::new(),
            locals,
            blocks,
        })
    }

    /// The upper bits of a `bool` returned by a C function are not defined. Grapsus tests,
    /// compares and casts a `bool` as a whole register, so they have to be cleared first. No
    /// C library function returns a `bool` with stray bits to test this by running it, so the
    /// test looks for the instruction.
    #[test]
    fn a_bool_returned_by_a_foreign_function_is_cut_to_its_low_byte() {
        let call = |callee| Term::Call {
            callee,
            args: Vec::new(),
            dest: vec![Local(0)],
            next: Some(BlockId(1)),
        };
        let program = Program {
            fns: vec![
                Function::Foreign {
                    name: "c_bool".to_string(),
                },
                function(Role::Main, vec![Ty::Bool], call(0)),
                function(Role::PanicHandler, Vec::new(), Term::Unreachable),
            ],
            panic_handler: 2,
        };
        let code = generate(&program).unwrap();
        let instructions = instructions(&code);
        let bl = code.foreign_calls[0].0 as usize / 4;
        assert_eq!(instructions[bl + 1], 0xAA00_03E9, "mov x9, x0");
        assert_eq!(instructions[bl + 2], 0x5300_1D29, "uxtb w9, w9");
        assert_eq!(instructions[bl + 3], 0xF900_03E9, "str x9, [sp]");
    }

    #[test]
    fn an_integer_returned_by_any_function_is_extended_by_its_type() {
        for (ty, extend) in [
            (IntTy::I8, 0x9340_1D29),
            (IntTy::U16, 0x5300_3D29),
            (IntTy::I32, 0x9340_7D29),
        ] {
            let call = Term::Call {
                callee: 0,
                args: Vec::new(),
                dest: vec![Local(0)],
                next: Some(BlockId(1)),
            };
            let program = Program {
                fns: vec![
                    Function::Foreign {
                        name: "c_int".to_string(),
                    },
                    function(Role::Main, vec![Ty::Int(ty)], call),
                    function(Role::PanicHandler, Vec::new(), Term::Unreachable),
                ],
                panic_handler: 2,
            };
            let code = generate(&program).unwrap();
            let bl = code.foreign_calls[0].0 as usize / 4;
            assert_eq!(instructions(&code)[bl + 2], extend, "{ty:?}");
        }
    }
}
