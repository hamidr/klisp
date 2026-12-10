use crate::ast::Pos;
use crate::ir::{ExprId, ExprNode, IrArena, LambdaId, LambdaNode, ParamNode, PatId, PatNode};
use crate::syntax::SymbolOrigin;

pub struct IrBuilder {
    pub ir: IrArena,
}

impl IrBuilder {
    pub fn new() -> Self {
        Self { ir: IrArena::new() }
    }

    fn node(&mut self, kind: ExprNode) -> ExprId {
        self.ir.push_expr(kind, Pos::default())
    }

    pub fn int(&mut self, n: i64) -> ExprId {
        self.node(ExprNode::Int(n))
    }

    pub fn text(&mut self, s: &str) -> ExprId {
        let sid = self.ir.intern_str(s);
        self.node(ExprNode::Text(sid))
    }

    pub fn var(&mut self, name: &str) -> ExprId {
        let sid = self.ir.intern_str(name);
        self.node(ExprNode::Var(sid, SymbolOrigin::User))
    }

    pub fn call(&mut self, items: Vec<ExprId>) -> ExprId {
        let (args_start, args_len) = self.ir.push_expr_slice(&items);
        self.node(ExprNode::Call {
            args_start,
            args_len,
        })
    }

    pub fn op(&mut self, name: &str, args: Vec<ExprId>) -> ExprId {
        let mut items = Vec::with_capacity(args.len() + 1);
        items.push(self.var(name));
        items.extend(args);
        self.call(items)
    }

    pub fn iff(&mut self, cond: ExprId, then_br: ExprId, else_br: ExprId) -> ExprId {
        self.node(ExprNode::If {
            cond,
            then_br,
            else_br,
        })
    }

    pub fn list(&mut self, items: Vec<ExprId>) -> ExprId {
        let (elems_start, elems_len) = self.ir.push_expr_slice(&items);
        self.node(ExprNode::List {
            elems_start,
            elems_len,
        })
    }

    pub fn let1(&mut self, name: &str, value: ExprId, body: ExprId) -> ExprId {
        let pat = self.pvar(name);
        let (binds_start, binds_len) = self.ir.push_pat_expr_slice(&[(pat, value)]);
        self.node(ExprNode::Let {
            binds_start,
            binds_len,
            body,
        })
    }

    pub fn matches(&mut self, scrutinee: ExprId, arms: Vec<(PatId, ExprId)>) -> ExprId {
        let match_arms: Vec<crate::ir::MatchArm> = arms
            .into_iter()
            .map(|(pat, body)| crate::ir::MatchArm {
                pat,
                guard: None,
                body,
            })
            .collect();
        let (arms_start, arms_len) = self.ir.push_match_arm_slice(&match_arms);
        self.node(ExprNode::Match {
            scrutinee,
            arms_start,
            arms_len,
        })
    }

    pub fn lambda_expr(&mut self, params: &[&str], body: ExprId) -> ExprId {
        let lam = self.lam(params, body);
        self.node(ExprNode::Lambda(lam))
    }

    pub fn lam(&mut self, params: &[&str], body: ExprId) -> LambdaId {
        let mut pnodes = Vec::with_capacity(params.len());
        for p in params {
            let sid = self.ir.intern_str(p);
            pnodes.push(ParamNode {
                name: sid,
                origin: SymbolOrigin::User,
                hint: None,
                pos: Pos::default(),
            });
        }
        let (params_start, params_len) = self.ir.push_params(&pnodes);
        self.ir.push_lambda(LambdaNode {
            params_start,
            params_len,
            body,
            ret_hint: None,
            pos: Pos::default(),
        })
    }

    fn pat(&mut self, kind: PatNode) -> PatId {
        self.ir.push_pat(kind, Pos::default())
    }

    pub fn pvar(&mut self, name: &str) -> PatId {
        let sid = self.ir.intern_str(name);
        self.pat(PatNode::Var(sid, SymbolOrigin::User))
    }

    pub fn pwild(&mut self) -> PatId {
        self.pat(PatNode::Wild)
    }

    pub fn pnil_list(&mut self) -> PatId {
        self.pat(PatNode::EmptyList)
    }

    pub fn pcons(&mut self, head: PatId, tail: PatId) -> PatId {
        self.pat(PatNode::Cons(head, tail))
    }
}
