//! Options in a function body (RFC-0013 §8): what a condition says about an option, and the
//! region in which one is known to be there.
//!
//! `when x is not none` narrows `x` from `option(T)` to `T` in its branch, `when x is none`
//! narrows it in the `else`, and a `when x is none` whose branch always leaves narrows the
//! rest of its block. `x` is a name or a path of record fields (`order.note`). What a
//! condition says is read by [`present`], the one source for the checker and the lowering
//! ([`crate::run`]), so what checks as a `T` is what is read as one.

use super::{FnCheck, Span, StmtKind, control};
use crate::expr::{BinOp, Expr, ExprKind, Ty, UnOp, canonical};
use crate::program::Stmt;

/// The path `e` names, when it is one that can be narrowed: a binding, or a record's fields
/// reached from one. An index is not a path: `xs[i]` may differ between two reads.
pub(crate) fn path(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Name(n) => Some(n.clone()),
        ExprKind::Field { base, name, .. } => Some(format!("{}.{name}", path(base)?)),
        _ => None,
    }
}

/// The paths that hold a value when `cond` is `truth`: `x` for `x is not none` when it holds
/// and for `x is none` when it does not. `and` says both of its sides when it holds, `or`
/// denies both when it does not, and `not` turns the question round.
pub(crate) fn present(cond: &Expr, truth: bool, out: &mut Vec<String>) {
    match &cond.kind {
        ExprKind::Binary {
            op: op @ (BinOp::Is | BinOp::IsNot),
            lhs,
            rhs,
            ..
        } => {
            let side = match (&lhs.kind, &rhs.kind) {
                (_, ExprKind::None) => lhs,
                (ExprKind::None, _) => rhs,
                _ => return,
            };
            if (*op == BinOp::IsNot) == truth {
                out.extend(path(side));
            }
        }
        ExprKind::Binary {
            op: BinOp::And,
            lhs,
            rhs,
            ..
        } if truth => {
            present(lhs, true, out);
            present(rhs, true, out);
        }
        ExprKind::Binary {
            op: BinOp::Or,
            lhs,
            rhs,
            ..
        } if !truth => {
            present(lhs, false, out);
            present(rhs, false, out);
        }
        ExprKind::Unary {
            op: UnOp::Not,
            operand,
        } => present(operand, !truth, out),
        _ => {}
    }
}

/// The paths a `when` statement leaves narrowed for the rest of its block (RFC-0013 §8's
/// guard): every branch leaves, so control goes on only when each condition did not hold.
/// `partial` and `in_loop` are [`control::exits`]'s.
pub(crate) fn after_guard(s: &Stmt, partial: &[(u32, u32)], in_loop: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let StmtKind::When {
        cond,
        then,
        else_whens,
        otherwise: None,
    } = &s.kind
        && control::exits(then, partial, in_loop)
        && else_whens
            .iter()
            .all(|w| control::exits(&w.body, partial, in_loop))
    {
        present(cond, false, &mut out);
        for w in else_whens {
            present(&w.cond, false, &mut out);
        }
    }
    out
}

impl FnCheck<'_> {
    /// `e`'s type where it is read: an option known to be there is its value (§8).
    pub(super) fn narrowed_type(&self, e: &Expr, t: Ty) -> Ty {
        match t {
            Ty::Option(inner)
                if !self.narrowed.is_empty()
                    && path(e).is_some_and(|p| self.narrowed.contains(&p)) =>
            {
                *inner
            }
            t => t,
        }
    }

    /// Record what `cond` being `truth` says, until the caller cuts the list back.
    pub(super) fn learn(&mut self, cond: &Expr, truth: bool) {
        present(cond, truth, &mut self.narrowed);
    }

    /// The type of `value`, assigned to `target` (a binding, or a field of one), which was
    /// declared `want`. Inside the region where `target` is known to be there, only a value
    /// may be put there, and a record may not be replaced while a path through it is known
    /// to be: either would end the region on a line the reader cannot see from its `when`
    /// (§8), so it is `MZ0710`.
    pub(super) fn assigned(&mut self, target: &str, at: Span, value: &Expr, want: Ty) -> Ty {
        let under = format!("{target}.");
        if let Some(p) = self
            .narrowed
            .iter()
            .find(|p| {
                p.strip_prefix(&under)
                    .is_some_and(|rest| self.reaches_an_option(want, rest))
            })
            .cloned()
        {
            self.expr_want(value, want);
            self.ends_region(&p, target, at, value);
            return Ty::Error;
        }
        match want {
            Ty::Option(inner) if self.narrowed.iter().any(|p| p == target) => {
                if matches!(value.kind, ExprKind::None) {
                    self.ends_region(target, target, at, value);
                    return Ty::Error;
                }
                let t = self.expr_want(value, *inner);
                if matches!(t, Ty::Option(_)) && t != *inner {
                    self.ends_region(target, target, at, value);
                    return Ty::Error;
                }
                if t == *inner { want } else { t }
            }
            _ => self.expr_want(value, want),
        }
    }

    /// Whether the fields `rest` names, read from a `from`, end at an option: `xs is not none`
    /// asks a collection whether it is empty, and narrows nothing.
    fn reaches_an_option(&self, from: Ty, rest: &str) -> bool {
        let mut ty = from;
        for field in rest.split('.') {
            while let Ty::Option(inner) = ty {
                ty = *inner;
            }
            let Ty::Record(name) = ty else { return false };
            let record = self.records.iter().find(|r| r.name == name);
            let Some(f) = record.and_then(|r| r.field(field)) else {
                return false;
            };
            ty = f.ty.ty;
        }
        matches!(ty, Ty::Option(_))
    }

    fn ends_region(&mut self, known: &str, target: &str, at: Span, value: &Expr) {
        self.err(
            "MZ0710",
            at,
            format!(
                "a `when` above found `{known}` there, and `{target} = {}` could take it away — bind what you need with `let` before this line and assign after the block that `when` is in",
                canonical(value)
            ),
        );
    }
}
