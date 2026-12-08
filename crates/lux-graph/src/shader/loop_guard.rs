//! IR-level loop guards (02 §10.5, M1c-B1 §7.1): hang protection against TDR / device loss,
//! not a content limit (both limits are raised by `//! lux.node loop_limit=N loop_budget=N`).
//!
//! For every `Statement::Loop` of every function (WGSL `loop`, `for` and `while` all lower to
//! it), with a fresh `u32` local `lux_lgN`:
//!
//! 1. `lux_lgN = 0u;` immediately before the loop in its parent block (nested loops reset per
//!    outer iteration);
//! 2. at the head of the loop body:
//!    ```wgsl
//!    lux_lgN = lux_lgN + 1u;
//!    if (lux_lgN > LIMIT) { break; }
//!    if (lux_budget == 0u) { break; }
//!    lux_budget = lux_budget - 1u;
//!    ```
//!
//! `lux_budget` is the prelude's private per-invocation budget, initialised by the call
//! wrapper; it bounds nested-loop totals, which a per-loop limit cannot (4096³ iterations would
//! still hang). The budget is tested before it is decremented, so it never wraps: once spent,
//! every loop breaks at its first iteration. A tripped guard just breaks — the shader goes on
//! with what it computed (no runtime diagnostic: that would need a readback).
//!
//! New expressions get their own `Emit` ranges (pre-emitted literals and pointers stay
//! outside them, as naga requires) and the loop's span, so diagnostics still map to the user's
//! loop.

use naga::{
    BinaryOperator, Block, Expression, Function, Handle, Literal, LocalVariable, Module, Range,
    Span, Statement, Type, TypeInner,
};

/// Inserts the guards into every function and entry point of `m`. Returns the number of loops
/// guarded.
///
/// # Errors
/// A message if the module lacks the prelude's `lux_budget` global.
pub fn apply(m: &mut Module, limit: u32) -> Result<usize, String> {
    let budget = m
        .global_variables
        .iter()
        .find(|(_, g)| g.name.as_deref() == Some("lux_budget"))
        .map(|(h, _)| h)
        .ok_or("module has no lux_budget global")?;
    let u32_ty = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(naga::Scalar::U32),
        },
        Span::UNDEFINED,
    );
    let mut count = 0;
    let mut next = 0u32;
    for (_, f) in m.functions.iter_mut() {
        count += guard_function(f, budget, u32_ty, limit, &mut next);
    }
    for ep in &mut m.entry_points {
        count += guard_function(&mut ep.function, budget, u32_ty, limit, &mut next);
    }
    Ok(count)
}

struct Cx<'a> {
    f_exprs: &'a mut naga::Arena<Expression>,
    locals: &'a mut naga::Arena<LocalVariable>,
    budget: Handle<naga::GlobalVariable>,
    u32_ty: Handle<Type>,
    limit: u32,
    next: &'a mut u32,
    count: usize,
}

fn guard_function(
    f: &mut Function,
    budget: Handle<naga::GlobalVariable>,
    u32_ty: Handle<Type>,
    limit: u32,
    next: &mut u32,
) -> usize {
    let body = std::mem::take(&mut f.body);
    let mut cx = Cx {
        f_exprs: &mut f.expressions,
        locals: &mut f.local_variables,
        budget,
        u32_ty,
        limit,
        next,
        count: 0,
    };
    f.body = guard_block(body, &mut cx);
    cx.count
}

fn lit(cx: &mut Cx<'_>, v: u32, span: Span) -> Handle<Expression> {
    cx.f_exprs.append(Expression::Literal(Literal::U32(v)), span)
}

/// Appends `exprs` (which must not need pre-emission) and an `Emit` covering them.
fn emit_range(
    cx: &mut Cx<'_>,
    block: &mut Block,
    span: Span,
    build: impl FnOnce(&mut Cx<'_>) -> Vec<Expression>,
) -> Vec<Handle<Expression>> {
    let exprs = build(cx);
    let handles: Vec<Handle<Expression>> = exprs
        .into_iter()
        .map(|e| cx.f_exprs.append(e, span))
        .collect();
    if let (Some(&first), Some(&last)) = (handles.first(), handles.last()) {
        block.push(
            Statement::Emit(Range::new_from_bounds(first, last)),
            span,
        );
    }
    handles
}

fn guard_block(block: Block, cx: &mut Cx<'_>) -> Block {
    let mut out = Block::with_capacity(block.len());
    for (stmt, span) in block.span_into_iter() {
        match stmt {
            Statement::Block(b) => out.push(Statement::Block(guard_block(b, cx)), span),
            Statement::If {
                condition,
                accept,
                reject,
            } => out.push(
                Statement::If {
                    condition,
                    accept: guard_block(accept, cx),
                    reject: guard_block(reject, cx),
                },
                span,
            ),
            Statement::Switch { selector, cases } => {
                let cases = cases
                    .into_iter()
                    .map(|mut c| {
                        c.body = guard_block(std::mem::take(&mut c.body), cx);
                        c
                    })
                    .collect();
                out.push(Statement::Switch { selector, cases }, span);
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                let body = guard_block(body, cx);
                let continuing = guard_block(continuing, cx);
                let n = *cx.next;
                *cx.next += 1;
                cx.count += 1;
                let lg = cx.locals.append(
                    LocalVariable {
                        name: Some(format!("lux_lg{n}")),
                        ty: cx.u32_ty,
                        init: None,
                    },
                    span,
                );
                let lg_ptr = cx.f_exprs.append(Expression::LocalVariable(lg), span);
                let budget_ptr = cx
                    .f_exprs
                    .append(Expression::GlobalVariable(cx.budget), span);
                let zero = lit(cx, 0, span);
                let one = lit(cx, 1, span);
                let lim = lit(cx, cx.limit, span);
                // 1. Reset before the loop.
                out.push(
                    Statement::Store {
                        pointer: lg_ptr,
                        value: zero,
                    },
                    span,
                );
                // 2. Guard at the body head.
                let mut head = Block::new();
                let inc = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Load { pointer: lg_ptr }]
                });
                let add = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Binary {
                        op: BinaryOperator::Add,
                        left: inc[0],
                        right: one,
                    }]
                });
                head.push(
                    Statement::Store {
                        pointer: lg_ptr,
                        value: add[0],
                    },
                    span,
                );
                let cur = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Load { pointer: lg_ptr }]
                });
                let over = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Binary {
                        op: BinaryOperator::Greater,
                        left: cur[0],
                        right: lim,
                    }]
                });
                head.push(break_if_true(over[0], span), span);
                let b = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Load {
                        pointer: budget_ptr,
                    }]
                });
                let spent = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Binary {
                        op: BinaryOperator::Equal,
                        left: b[0],
                        right: zero,
                    }]
                });
                head.push(break_if_true(spent[0], span), span);
                let b2 = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Load {
                        pointer: budget_ptr,
                    }]
                });
                let dec = emit_range(cx, &mut head, span, |_| {
                    vec![Expression::Binary {
                        op: BinaryOperator::Subtract,
                        left: b2[0],
                        right: one,
                    }]
                });
                head.push(
                    Statement::Store {
                        pointer: budget_ptr,
                        value: dec[0],
                    },
                    span,
                );
                head.extend_block(body);
                out.push(
                    Statement::Loop {
                        body: head,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            other => out.push(other, span),
        }
    }
    out
}

fn break_if_true(cond: Handle<Expression>, span: Span) -> Statement {
    let mut accept = Block::new();
    accept.push(Statement::Break, span);
    Statement::If {
        condition: cond,
        accept,
        reject: Block::new(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const SRC: &str = "
var<private> lux_budget: u32;
fn f(n: i32) -> f32 {
    var acc = 0.0;
    for (var i = 0; i < n; i++) {
        var j = 0;
        while (j < n) { acc += 1.0; j++; }
    }
    loop { if (acc > 3.0) { break; } acc += 0.5; }
    return acc;
}
@compute @workgroup_size(1) fn main() { lux_budget = 10u; _ = f(3); }
";

    fn count_loops(b: &Block, depth: usize, out: &mut Vec<(usize, usize)>) {
        for (i, s) in b.iter().enumerate() {
            match s {
                Statement::Loop { body, .. } => {
                    out.push((depth, i));
                    count_loops(body, depth + 1, out);
                }
                Statement::Block(x) => count_loops(x, depth, out),
                Statement::If { accept, reject, .. } => {
                    count_loops(accept, depth, out);
                    count_loops(reject, depth, out);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn structure_and_validation() {
        let mut m = naga::front::wgsl::parse_str(SRC).unwrap();
        let n = apply(&mut m, 77).unwrap();
        assert_eq!(n, 3);
        let f = m.functions.iter().next().unwrap().1;
        // Three counters.
        let names: Vec<_> = f
            .local_variables
            .iter()
            .filter_map(|(_, l)| l.name.clone())
            .filter(|n| n.starts_with("lux_lg"))
            .collect();
        assert_eq!(names.len(), 3);
        // Every loop is preceded by a Store (the reset) and its body starts with the guard.
        fn check(b: &Block) {
            for (i, s) in b.iter().enumerate() {
                if let Statement::Loop { body, .. } = s {
                    assert!(matches!(b[i - 1], Statement::Store { .. }));
                    assert!(matches!(body[0], Statement::Emit(_)));
                    let ifs = body
                        .iter()
                        .take(12)
                        .filter(|s| {
                            matches!(s, Statement::If { accept, .. } if matches!(accept[0], Statement::Break))
                        })
                        .count();
                    assert_eq!(ifs, 2);
                    check(body);
                }
                match s {
                    Statement::Block(x) => check(x),
                    Statement::If { accept, reject, .. } => {
                        check(accept);
                        check(reject);
                    }
                    _ => {}
                }
            }
        }
        check(&f.body);
        let mut loops = Vec::new();
        count_loops(&f.body, 0, &mut loops);
        assert_eq!(loops.iter().filter(|(d, _)| *d == 1).count(), 1, "nested");
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&m)
        .unwrap();
        let text =
            naga::back::wgsl::write_string(&m, &info, naga::back::wgsl::WriterFlags::empty())
                .unwrap();
        assert!(text.contains("77u"), "{text}");
        assert!(text.contains("lux_budget"), "{text}");
        // The emitted text re-parses.
        naga::front::wgsl::parse_str(&text).unwrap();
    }

    #[test]
    fn missing_budget_is_an_error() {
        let mut m = naga::front::wgsl::parse_str("fn f() { loop { break; } }").unwrap();
        assert!(apply(&mut m, 1).is_err());
    }
}
