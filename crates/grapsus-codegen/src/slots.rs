//! Decides which stack slot each local of a function lives in.
//!
//! Giving every local a slot of its own is correct and wasteful: an expression of any size
//! leaves a trail of temporaries, each used once, and a function's frame grows with the amount
//! of code in it. Recursion then runs out of stack far sooner than it should.
//!
//! Two locals can share a slot if they are never both *live*, where live means holding a value
//! that may still be read. This module finds where each local is live, summarizes that as one
//! range of positions in the order the code is emitted, and hands out slots so that locals with
//! overlapping ranges get different ones.
//!
//! The range is a simplification that errs on the safe side. It runs from the first position
//! where the local is live or assigned to the last, so it also covers any gap in between where
//! the local is in fact dead. Every position where a local is live lies inside its range, so
//! two locals with ranges that do not overlap are never live together.

use grapsus_ir::{Body, Local, Operand, Rvalue, Term};

/// Past this many locals the analysis is skipped and every local gets a slot of its own. Such a
/// function is far over the frame limit either way and is refused; this only bounds the work
/// done before refusing it.
const MAX_ANALYZED_LOCALS: usize = 1 << 15;

/// The slot of each local, counted in 8-byte units from the stack pointer, and how many slots
/// the frame needs. A local that reachable code never touches has no slot.
pub(crate) struct Slots {
    pub of_local: Vec<Option<u32>>,
    pub count: u32,
}

/// A set of locals, one bit each.
#[derive(Clone, PartialEq)]
struct LocalSet(Vec<u64>);

impl LocalSet {
    fn new(locals: usize) -> Self {
        Self(vec![0; locals.div_ceil(64)])
    }

    fn insert(&mut self, local: Local) {
        self.0[local.0 as usize / 64] |= 1 << (local.0 % 64);
    }

    fn remove(&mut self, local: Local) {
        self.0[local.0 as usize / 64] &= !(1 << (local.0 % 64));
    }

    fn contains(&self, local: Local) -> bool {
        self.0[local.0 as usize / 64] & (1 << (local.0 % 64)) != 0
    }

    fn union(&mut self, other: &LocalSet) {
        for (word, other) in self.0.iter_mut().zip(&other.0) {
            *word |= other;
        }
    }

    fn iter(&self) -> impl Iterator<Item = Local> + '_ {
        (0..self.0.len() as u32 * 64)
            .map(Local)
            .filter(|local| self.contains(*local))
    }
}

fn operand_local(operand: &Operand) -> Option<Local> {
    match operand {
        Operand::Local(local) => Some(*local),
        Operand::Const(_) | Operand::Unit => None,
    }
}

/// The locals a statement's value reads.
fn rvalue_uses(value: &Rvalue) -> impl Iterator<Item = Local> {
    let operands = match value {
        Rvalue::Use(operand) | Rvalue::Unary { arg: operand, .. } | Rvalue::Cast { arg: operand, .. } => {
            [Some(operand), None]
        }
        Rvalue::Binary { lhs, rhs, .. } => [Some(lhs), Some(rhs)],
    };
    operands.into_iter().flatten().filter_map(operand_local)
}

/// The locals a terminator reads, the locals it assigns, and where control may go next.
fn term_parts(term: &Term) -> (Vec<Local>, Vec<Local>, Vec<usize>) {
    match term {
        Term::Goto(next) => (Vec::new(), Vec::new(), vec![next.0 as usize]),
        Term::Branch {
            cond,
            then,
            otherwise,
        } => (
            operand_local(cond).into_iter().collect(),
            Vec::new(),
            vec![then.0 as usize, otherwise.0 as usize],
        ),
        Term::Return(values) => (
            values.iter().filter_map(operand_local).collect(),
            Vec::new(),
            Vec::new(),
        ),
        Term::Call { args, dest, next, .. } => (
            args.iter().filter_map(operand_local).collect(),
            dest.clone(),
            next.iter().map(|next| next.0 as usize).collect(),
        ),
        Term::Unreachable => (Vec::new(), Vec::new(), Vec::new()),
    }
}

pub(crate) fn assign(body: &Body, reachable: &[bool]) -> Slots {
    let locals = body.locals.len();
    if locals > MAX_ANALYZED_LOCALS {
        return Slots {
            of_local: (0..locals as u32).map(Some).collect(),
            count: locals as u32,
        };
    }

    // Which locals are live when each block is entered. A local is live at a point if some path
    // from there reads it before assigning it. Worked out backwards, block by block, until
    // nothing changes.
    let mut live_in = vec![LocalSet::new(locals); body.blocks.len()];
    let live_out = |live_in: &[LocalSet], term: &Term| {
        let mut live = LocalSet::new(locals);
        for next in term_parts(term).2 {
            live.union(&live_in[next]);
        }
        live
    };
    let mut changed = true;
    while changed {
        changed = false;
        for (index, block) in body.blocks.iter().enumerate().rev() {
            if !reachable[index] {
                continue;
            }
            let mut live = live_out(&live_in, &block.term);
            let (uses, dest, _) = term_parts(&block.term);
            dest.into_iter().for_each(|dest| live.remove(dest));
            uses.into_iter().for_each(|local| live.insert(local));
            for stmt in block.stmts.iter().rev() {
                live.remove(stmt.dest);
                rvalue_uses(&stmt.value).for_each(|local| live.insert(local));
            }
            if live != live_in[index] {
                live_in[index] = live;
                changed = true;
            }
        }
    }

    // The range of each local, in positions that follow the order code is emitted in. Each
    // statement or terminator has two positions: one where it reads, then one where it writes.
    // A statement can therefore put its result in the slot of an operand it reads for the last
    // time, which is safe because operands are loaded into registers before the result is
    // stored.
    let mut ranges: Vec<Option<(u32, u32)>> = vec![None; locals];
    let mut touch = |local: Local, position: u32| {
        let range = ranges[local.0 as usize].get_or_insert((position, position));
        *range = (range.0.min(position), range.1.max(position));
    };
    // Arguments are written into their locals before the first statement.
    let mut position = 0u32;
    body.params.iter().for_each(|param| touch(*param, 0));
    for (index, block) in body.blocks.iter().enumerate() {
        if !reachable[index] {
            continue;
        }
        position += 1;
        live_in[index].iter().for_each(|local| touch(local, position));
        for stmt in &block.stmts {
            position += 1;
            rvalue_uses(&stmt.value).for_each(|local| touch(local, position));
            position += 1;
            touch(stmt.dest, position);
        }
        let (uses, dest, _) = term_parts(&block.term);
        position += 1;
        uses.into_iter().for_each(|local| touch(local, position));
        position += 1;
        dest.into_iter().for_each(|dest| touch(dest, position));
        live_out(&live_in, &block.term)
            .iter()
            .for_each(|local| touch(local, position));
    }

    // Hand out slots in order of where ranges start, reusing the slot of any range that has
    // already ended.
    let mut order: Vec<(u32, u32, usize)> = ranges
        .iter()
        .enumerate()
        .filter_map(|(local, range)| range.map(|(start, end)| (start, end, local)))
        .collect();
    order.sort_unstable();
    let mut of_local = vec![None; locals];
    // Slots in use, as (end of the range occupying it, slot), and slots free again.
    let mut busy: Vec<(u32, u32)> = Vec::new();
    let mut free: Vec<u32> = Vec::new();
    let mut count = 0u32;
    for (start, end, local) in order {
        busy.retain(|&(busy_end, slot)| {
            let ended = busy_end < start;
            if ended {
                free.push(slot);
            }
            !ended
        });
        let slot = free.pop().unwrap_or_else(|| {
            count += 1;
            count - 1
        });
        busy.push((end, slot));
        of_local[local] = Some(slot);
    }
    Slots { of_local, count }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grapsus_ir::{BinOp, Block, BlockId, IntTy, Role, Stmt, Ty};

    const INT: Ty = Ty::Int(IntTy::I64);

    fn body(locals: usize, params: Vec<Local>, blocks: Vec<Block>) -> Body {
        Body {
            name: "f".to_string(),
            role: Role::Plain,
            params,
            locals: vec![INT; locals],
            blocks,
        }
    }

    fn add(dest: u32, lhs: u32, rhs: u32) -> Stmt {
        let (lhs, rhs) = (Operand::Local(Local(lhs)), Operand::Local(Local(rhs)));
        Stmt {
            dest: Local(dest),
            value: Rvalue::Binary {
                op: BinOp::Add,
                ty: INT,
                lhs,
                rhs,
                rhs_ty: INT,
            },
        }
    }

    fn slots(body: &Body) -> Slots {
        assign(body, &body.reachable())
    }

    #[test]
    fn a_chain_of_temporaries_shares_slots() {
        // t1 = p + p; t2 = t1 + p; ... each temporary dies when the next is computed.
        let stmts = (1..100).map(|temp| add(temp, temp - 1, 0)).collect();
        let block = Block {
            stmts,
            term: Term::Return(vec![Operand::Local(Local(99))]),
        };
        let slots = slots(&body(100, vec![Local(0)], vec![block]));
        assert_eq!(slots.count, 2, "the parameter and one temporary at a time");
    }

    #[test]
    fn locals_that_are_live_together_get_different_slots() {
        // t1 = p + p; t2 = p + p; t3 = t1 + t2
        let block = Block {
            stmts: vec![add(1, 0, 0), add(2, 0, 0), add(3, 1, 2)],
            term: Term::Return(vec![Operand::Local(Local(3))]),
        };
        let slots = slots(&body(4, vec![Local(0)], vec![block]));
        let slot = |local: usize| slots.of_local[local].unwrap();
        assert_ne!(slot(1), slot(2));
        assert_ne!(
            slot(0),
            slot(1),
            "the parameter is read again after `t1` is written"
        );
        // `t2` may take the parameter's slot: computing it is the last time the parameter is read.
        assert_eq!(slots.count, 2);
    }

    #[test]
    fn a_local_read_after_a_loop_keeps_its_slot_through_the_loop() {
        // Block 0: a = p + p; goto 1. Block 1: t = p + p; if t goto 1 else 2. Block 2: return a.
        let blocks = vec![
            Block {
                stmts: vec![add(1, 0, 0)],
                term: Term::Goto(BlockId(1)),
            },
            Block {
                stmts: vec![add(2, 0, 0)],
                term: Term::Branch {
                    cond: Operand::Local(Local(2)),
                    then: BlockId(1),
                    otherwise: BlockId(2),
                },
            },
            Block {
                stmts: Vec::new(),
                term: Term::Return(vec![Operand::Local(Local(1))]),
            },
        ];
        let slots = slots(&body(3, vec![Local(0)], blocks));
        let slot = |local: usize| slots.of_local[local].unwrap();
        assert_ne!(slot(1), slot(2), "`a` is live while the loop computes `t`");
        assert_ne!(
            slot(0),
            slot(2),
            "the parameter is read again on every turn of the loop"
        );
    }

    #[test]
    fn a_value_carried_around_a_loop_is_live_across_the_back_edge() {
        // Block 0: a = p + p; goto 1. Block 1: b = a + p; t = p + p; a = b + t; if t goto 1 else 2.
        // Block 2: return a. `a` is read at the top of block 1 after being written at its bottom.
        let blocks = vec![
            Block {
                stmts: vec![add(1, 0, 0)],
                term: Term::Goto(BlockId(1)),
            },
            Block {
                stmts: vec![add(2, 1, 0), add(3, 0, 0), add(1, 2, 3)],
                term: Term::Branch {
                    cond: Operand::Local(Local(3)),
                    then: BlockId(1),
                    otherwise: BlockId(2),
                },
            },
            Block {
                stmts: Vec::new(),
                term: Term::Return(vec![Operand::Local(Local(1))]),
            },
        ];
        let slots = slots(&body(4, vec![Local(0)], blocks));
        let slot = |local: usize| slots.of_local[local].unwrap();
        for other in [0, 2, 3] {
            assert_ne!(
                slot(1),
                slot(other),
                "`a` holds a value all the way round the loop"
            );
        }
    }

    #[test]
    fn a_value_is_live_from_the_start_of_a_block_emitted_before_the_one_that_computes_it() {
        // Blocks are emitted in the order they were created, which is not the order they run
        // in: the block after a loop comes before the loop's body. Block 0: goto 2. Block 2:
        // x = p + p; goto 1. Block 1: unused = p + p; r = x + p; return r. Going by position
        // alone, `x` is first touched where `r` reads it, after `unused` is finished with.
        let blocks = vec![
            Block {
                stmts: Vec::new(),
                term: Term::Goto(BlockId(2)),
            },
            Block {
                stmts: vec![add(2, 0, 0), add(3, 1, 0)],
                term: Term::Return(vec![Operand::Local(Local(3))]),
            },
            Block {
                stmts: vec![add(1, 0, 0)],
                term: Term::Goto(BlockId(1)),
            },
        ];
        let slots = slots(&body(4, vec![Local(0)], blocks));
        let slot = |local: usize| slots.of_local[local].unwrap();
        assert_ne!(
            slot(1),
            slot(2),
            "`x` already holds its value when `unused` is written"
        );
    }

    #[test]
    fn a_result_that_is_never_read_still_has_somewhere_to_go() {
        let block = Block {
            stmts: vec![add(1, 0, 0), add(2, 0, 0)],
            term: Term::Return(vec![Operand::Local(Local(0))]),
        };
        let slots = slots(&body(3, vec![Local(0)], vec![block]));
        let slot = |local: usize| slots.of_local[local].unwrap();
        assert_ne!(
            slot(1),
            slot(0),
            "storing the unused result must not overwrite the parameter"
        );
        assert_ne!(slot(2), slot(0));
    }
}
