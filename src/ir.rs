use crate::ast::Pos;
use crate::diag::Diagnostic;
use crate::syntax::SymbolOrigin;
use crate::types::{TypeArena, TypeId, TypeNode};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const EMPTY_BUCKET: u32 = u32::MAX;
const NO_PAYLOAD: u32 = u32::MAX;
const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

#[inline]
fn fx_mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(FX_SEED)
}

#[inline]
fn fx_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h = fx_mix(h, u64::from(b));
    }
    h
}

pub(crate) fn heapsort_by<T, F>(slice: &mut [T], mut cmp: F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    let len = slice.len();
    if len <= 1 {
        return;
    }
    let mut start = len / 2;
    while start > 0 {
        start -= 1;
        sift_down(slice, start, len, &mut cmp);
    }
    let mut end = len;
    while end > 1 {
        end -= 1;
        slice.swap(0, end);
        sift_down(slice, 0, end, &mut cmp);
    }
}

fn sift_down<T, F>(slice: &mut [T], mut root: usize, end: usize, cmp: &mut F)
where
    F: FnMut(&T, &T) -> Ordering,
{
    loop {
        let left = 2 * root + 1;
        if left >= end {
            break;
        }
        let right = left + 1;
        let mut largest = root;
        if cmp(&slice[left], &slice[largest]) == Ordering::Greater {
            largest = left;
        }
        if right < end && cmp(&slice[right], &slice[largest]) == Ordering::Greater {
            largest = right;
        }
        if largest == root {
            break;
        }
        slice.swap(root, largest);
        root = largest;
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct StrId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ExprId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct PatId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HintId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct LambdaId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct EnumId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SigEffectRowId(pub(crate) u32);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum HintNode {
    Int,
    Float,
    Text,
    Bool,
    Char,
    Unit,
    Bytes,
    Dyn,
    Var(StrId),
    Alias(StrId),
    Option(HintId),
    Result(HintId, HintId),
    List(HintId),
    Map(HintId, HintId),
    Set(HintId),
    Tuple {
        start: u32,
        len: u32,
    },
    Record {
        start: u32,
        len: u32,
    },
    OpenRecord {
        start: u32,
        len: u32,
    },
    Pipe(HintId),
    Fn {
        args_start: u32,
        args_len: u32,
        ret: HintId,
        eff: SigEffectRowId,
    },
}

const _: () = assert!(std::mem::size_of::<HintNode>() <= 24);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnumDef {
    pub(crate) name: StrId,
    pub(crate) variants_start: u32,
    pub(crate) variants_len: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct SigEffectRowNode {
    pub(crate) io_untagged: bool,
    pub(crate) io_caps_start: u32,
    pub(crate) io_caps_len: u32,
    pub(crate) fails_start: u32,
    pub(crate) fails_len: u32,
    pub(crate) tail: Option<StrId>,
}

#[cfg(feature = "modules")]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct DefSigIr {
    pub(crate) name: StrId,
    pub(crate) params_start: u32,
    pub(crate) params_len: u32,
    pub(crate) ret: HintId,
    pub(crate) effects: SigEffectRowId,
    pub(crate) pos: Pos,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum PatNode {
    Wild,
    Var(StrId, SymbolOrigin),
    Int(i64),
    Bool(bool),
    Text(StrId),
    Char(char),
    Unit,
    EmptyList,
    Cons(PatId, PatId),
    Nil,
    Some(PatId),
    Ok(PatId),
    Err(PatId),
    Tuple {
        start: u32,
        len: u32,
    },
    Record {
        start: u32,
        len: u32,
    },
    Variant {
        enum_id: EnumId,
        tag: StrId,
        payload: Option<PatId>,
    },
    As(StrId, SymbolOrigin, PatId),
    Or {
        start: u32,
        len: u32,
    },
}

const _: () = assert!(std::mem::size_of::<PatNode>() <= 24);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct MatchArm {
    pub(crate) pat: PatId,
    pub(crate) guard: Option<ExprId>,
    pub(crate) body: ExprId,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct WithHandler {
    pub(crate) op: StrId,
    pub(crate) op_pos: Pos,
    pub(crate) handler: ExprId,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExprNode {
    Int(i64),
    Float(u64),
    Bool(bool),
    Text(StrId),
    Char(char),
    Unit,
    Nil,
    Var(StrId, SymbolOrigin),
    If {
        cond: ExprId,
        then_br: ExprId,
        else_br: ExprId,
    },
    Cond {
        clauses_start: u32,
        clauses_len: u32,
        default: ExprId,
    },
    Let {
        binds_start: u32,
        binds_len: u32,
        body: ExprId,
    },
    Loop {
        binds_start: u32,
        binds_len: u32,
        body: ExprId,
    },
    Recur {
        args_start: u32,
        args_len: u32,
    },
    Match {
        scrutinee: ExprId,
        arms_start: u32,
        arms_len: u32,
    },
    Fail(ExprId),
    Recover {
        body: ExprId,
        arms_start: u32,
        arms_len: u32,
    },
    Finally {
        body: ExprId,
        cleanup: ExprId,
    },
    With {
        handlers_start: u32,
        handlers_len: u32,
        body: ExprId,
    },
    Try(ExprId),
    Call {
        args_start: u32,
        args_len: u32,
    },
    List {
        elems_start: u32,
        elems_len: u32,
    },
    Map {
        pairs_start: u32,
        pairs_len: u32,
    },
    Record {
        fields_start: u32,
        fields_len: u32,
    },
    GetField {
        target: ExprId,
        field: StrId,
    },
    SetFields {
        target: ExprId,
        updates_start: u32,
        updates_len: u32,
    },
    UpdateField {
        target: ExprId,
        field: StrId,
        func: ExprId,
    },
    Set {
        elems_start: u32,
        elems_len: u32,
    },
    Tuple {
        elems_start: u32,
        elems_len: u32,
    },
    Variant {
        enum_id: EnumId,
        tag: StrId,
        payload: Option<ExprId>,
    },
    Lambda(LambdaId),
    Lazy(ExprId),
    Decode {
        hint: HintId,
        expr: ExprId,
    },
    Encode(ExprId),
}

const _: () = assert!(std::mem::size_of::<ExprNode>() <= 24);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct LambdaNode {
    pub(crate) params_start: u32,
    pub(crate) params_len: u32,
    pub(crate) body: ExprId,
    pub(crate) ret_hint: Option<HintId>,
    pub(crate) pos: Pos,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParamNode {
    pub(crate) name: StrId,
    pub(crate) origin: SymbolOrigin,
    pub(crate) hint: Option<HintId>,
    pub(crate) pos: Pos,
}

#[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
#[derive(Clone, Debug)]
pub(crate) enum TypeDefEntry {
    Alias {
        rhs: HintId,
        private: bool,
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        pos: Pos,
        source: String,
    },
    ScriptOpaque {
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        underlying: HintId,
        key: bool,
        ord: bool,
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        pos: Pos,
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        source: String,
    },
    Enum {
        enum_id: EnumId,
        private: bool,
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        key: bool,
        ord: bool,
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        pos: Pos,
        #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
        source: String,
    },
    Opaque {
        key: bool,
        ord: bool,
    },
}

#[derive(Clone)]
pub(crate) struct IrArena {
    strings: Vec<Arc<str>>,
    str_buckets: Vec<u32>,

    exprs: Vec<ExprNode>,
    expr_pos: Vec<Pos>,
    expr_pool: Vec<ExprId>,
    expr_pair_pool: Vec<(ExprId, ExprId)>,
    pat_expr_pool: Vec<(PatId, ExprId)>,
    match_arm_pool: Vec<MatchArm>,
    field_expr_pool: Vec<(StrId, ExprId)>,
    with_handler_pool: Vec<WithHandler>,
    lambdas: Vec<LambdaNode>,
    params: Vec<ParamNode>,

    pats: Vec<PatNode>,
    pat_pos: Vec<Pos>,
    pat_pool: Vec<PatId>,
    pat_field_pool: Vec<(StrId, PatId)>,

    hints: Vec<HintNode>,
    hint_pos: Vec<Pos>,
    hint_pool: Vec<HintId>,
    hint_field_pool: Vec<(StrId, HintId)>,
    sig_effects: Vec<SigEffectRowNode>,
    sig_io_caps_pool: Vec<(StrId, Pos)>,
    enums: Vec<EnumDef>,
    enum_variants: Vec<(StrId, Option<HintId>, Pos)>,

    pub(crate) type_defs: BTreeMap<StrId, TypeDefEntry>,
    string_bytes: usize,
    charged_bytes: usize,
}

impl Default for IrArena {
    fn default() -> Self {
        Self::new()
    }
}

fn ir_vec_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(std::mem::size_of::<T>())
}

impl IrArena {
    pub(crate) fn new() -> Self {
        Self {
            strings: Vec::new(),
            str_buckets: Vec::new(),
            exprs: Vec::new(),
            expr_pos: Vec::new(),
            expr_pool: Vec::new(),
            expr_pair_pool: Vec::new(),
            pat_expr_pool: Vec::new(),
            match_arm_pool: Vec::new(),
            field_expr_pool: Vec::new(),
            with_handler_pool: Vec::new(),
            lambdas: Vec::new(),
            params: Vec::new(),
            pats: Vec::new(),
            pat_pos: Vec::new(),
            pat_pool: Vec::new(),
            pat_field_pool: Vec::new(),
            hints: Vec::new(),
            hint_pos: Vec::new(),
            hint_pool: Vec::new(),
            hint_field_pool: Vec::new(),
            sig_effects: Vec::new(),
            sig_io_caps_pool: Vec::new(),
            enums: Vec::new(),
            enum_variants: Vec::new(),
            type_defs: BTreeMap::new(),
            string_bytes: 0,
            charged_bytes: 0,
        }
    }

    pub(crate) fn arena_bytes(&self) -> usize {
        ir_vec_bytes(&self.strings)
            .saturating_add(self.string_bytes)
            .saturating_add(ir_vec_bytes(&self.str_buckets))
            .saturating_add(ir_vec_bytes(&self.exprs))
            .saturating_add(ir_vec_bytes(&self.expr_pos))
            .saturating_add(ir_vec_bytes(&self.expr_pool))
            .saturating_add(ir_vec_bytes(&self.expr_pair_pool))
            .saturating_add(ir_vec_bytes(&self.pat_expr_pool))
            .saturating_add(ir_vec_bytes(&self.match_arm_pool))
            .saturating_add(ir_vec_bytes(&self.field_expr_pool))
            .saturating_add(ir_vec_bytes(&self.with_handler_pool))
            .saturating_add(ir_vec_bytes(&self.lambdas))
            .saturating_add(ir_vec_bytes(&self.params))
            .saturating_add(ir_vec_bytes(&self.pats))
            .saturating_add(ir_vec_bytes(&self.pat_pos))
            .saturating_add(ir_vec_bytes(&self.pat_pool))
            .saturating_add(ir_vec_bytes(&self.pat_field_pool))
            .saturating_add(ir_vec_bytes(&self.hints))
            .saturating_add(ir_vec_bytes(&self.hint_pos))
            .saturating_add(ir_vec_bytes(&self.hint_pool))
            .saturating_add(ir_vec_bytes(&self.hint_field_pool))
            .saturating_add(ir_vec_bytes(&self.sig_effects))
            .saturating_add(ir_vec_bytes(&self.sig_io_caps_pool))
            .saturating_add(ir_vec_bytes(&self.enums))
            .saturating_add(ir_vec_bytes(&self.enum_variants))
            .saturating_add(
                self.type_defs
                    .len()
                    .saturating_mul(std::mem::size_of::<(StrId, TypeDefEntry)>()),
            )
    }

    #[inline]
    pub(crate) fn charge_budget(
        &mut self,
        budget: &mut crate::budget::CompileBudgetGuard<'_>,
    ) -> Result<(), crate::budget::BudgetExceeded> {
        if budget.is_active() {
            let bytes = self.arena_bytes();
            budget.charge_delta(&mut self.charged_bytes, bytes)?;
        }
        Ok(())
    }

    pub(crate) fn with_small_cap() -> Self {
        Self {
            strings: Vec::with_capacity(8),
            str_buckets: vec![EMPTY_BUCKET; 16],
            exprs: Vec::with_capacity(16),
            expr_pos: Vec::with_capacity(16),
            expr_pool: Vec::with_capacity(16),
            lambdas: Vec::with_capacity(2),
            params: Vec::with_capacity(4),
            ..Self::new()
        }
    }

    pub(crate) fn intern_str(&mut self, s: &str) -> StrId {
        if self.str_buckets.is_empty() {
            self.str_buckets = vec![EMPTY_BUCKET; 16];
        }
        let h = fx_bytes(0, s.as_bytes());
        let mask = self.str_buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.str_buckets[idx];
            if slot == EMPTY_BUCKET {
                let id = u32::try_from(self.strings.len()).expect("string pool overflow");
                self.string_bytes = self.string_bytes.saturating_add(s.len());
                self.strings.push(Arc::from(s));
                self.str_buckets[idx] = id;
                if (self.strings.len() + 1) * 10 >= self.str_buckets.len() * 7 {
                    self.rehash_strings();
                }
                return StrId(id);
            }
            if &*self.strings[slot as usize] == s {
                return StrId(slot);
            }
            idx = (idx + 1) & mask;
        }
    }

    pub(crate) fn intern_arc_str(&mut self, s: Arc<str>) -> StrId {
        if self.str_buckets.is_empty() {
            self.str_buckets = vec![EMPTY_BUCKET; 16];
        }
        let h = fx_bytes(0, s.as_bytes());
        let mask = self.str_buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.str_buckets[idx];
            if slot == EMPTY_BUCKET {
                let id = u32::try_from(self.strings.len()).expect("string pool overflow");
                self.string_bytes = self.string_bytes.saturating_add(s.len());
                self.strings.push(s);
                self.str_buckets[idx] = id;
                if (self.strings.len() + 1) * 10 >= self.str_buckets.len() * 7 {
                    self.rehash_strings();
                }
                return StrId(id);
            }
            if *self.strings[slot as usize] == *s {
                return StrId(slot);
            }
            idx = (idx + 1) & mask;
        }
    }

    pub(crate) fn lookup_str(&self, s: &str) -> Option<StrId> {
        if self.str_buckets.is_empty() {
            return None;
        }
        let h = fx_bytes(0, s.as_bytes());
        let mask = self.str_buckets.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.str_buckets[idx];
            if slot == EMPTY_BUCKET {
                return None;
            }
            if &*self.strings[slot as usize] == s {
                return Some(StrId(slot));
            }
            idx = (idx + 1) & mask;
        }
    }

    fn rehash_strings(&mut self) {
        let new_cap = self.str_buckets.len() * 2;
        let mask = new_cap - 1;
        let mut new_buckets = vec![EMPTY_BUCKET; new_cap];
        for (i, s) in self.strings.iter().enumerate() {
            let h = fx_bytes(0, s.as_bytes());
            let mut idx = (h as usize) & mask;
            while new_buckets[idx] != EMPTY_BUCKET {
                idx = (idx + 1) & mask;
            }
            new_buckets[idx] = i as u32;
        }
        self.str_buckets = new_buckets;
    }

    #[inline]
    pub(crate) fn str(&self, id: StrId) -> &str {
        &self.strings[id.0 as usize]
    }

    #[inline]
    pub(crate) fn str_arc(&self, id: StrId) -> Arc<str> {
        Arc::clone(&self.strings[id.0 as usize])
    }

    #[inline]
    pub(crate) fn str_count(&self) -> usize {
        self.strings.len()
    }

    pub(crate) fn push_expr(&mut self, node: ExprNode, pos: Pos) -> ExprId {
        let id = u32::try_from(self.exprs.len()).expect("expr arena overflow");
        self.exprs.push(node);
        self.expr_pos.push(pos);
        ExprId(id)
    }

    #[inline]
    pub(crate) fn expr(&self, id: ExprId) -> ExprNode {
        self.exprs[id.0 as usize]
    }

    #[inline]
    pub(crate) fn expr_pos(&self, id: ExprId) -> Pos {
        self.expr_pos[id.0 as usize]
    }

    #[inline]
    pub(crate) fn expr_count(&self) -> usize {
        self.exprs.len()
    }

    pub(crate) fn push_expr_slice(&mut self, items: &[ExprId]) -> (u32, u32) {
        let start = u32::try_from(self.expr_pool.len()).expect("expr pool overflow");
        let len = u32::try_from(items.len()).expect("expr slice too large");
        self.expr_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn expr_slice(&self, start: u32, len: u32) -> &[ExprId] {
        let s = start as usize;
        &self.expr_pool[s..s + len as usize]
    }

    pub(crate) fn push_expr_pair_slice(&mut self, items: &[(ExprId, ExprId)]) -> (u32, u32) {
        let start = u32::try_from(self.expr_pair_pool.len()).expect("expr pair pool overflow");
        let len = u32::try_from(items.len()).expect("expr pair slice too large");
        self.expr_pair_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn expr_pair_slice(&self, start: u32, len: u32) -> &[(ExprId, ExprId)] {
        let s = start as usize;
        &self.expr_pair_pool[s..s + len as usize]
    }

    pub(crate) fn push_pat_expr_slice(&mut self, items: &[(PatId, ExprId)]) -> (u32, u32) {
        let start = u32::try_from(self.pat_expr_pool.len()).expect("pat expr pool overflow");
        let len = u32::try_from(items.len()).expect("pat expr slice too large");
        self.pat_expr_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn pat_expr_slice(&self, start: u32, len: u32) -> &[(PatId, ExprId)] {
        let s = start as usize;
        &self.pat_expr_pool[s..s + len as usize]
    }

    pub(crate) fn push_match_arm_slice(&mut self, items: &[MatchArm]) -> (u32, u32) {
        let start = u32::try_from(self.match_arm_pool.len()).expect("match arm pool overflow");
        let len = u32::try_from(items.len()).expect("match arm slice too large");
        self.match_arm_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn match_arm_slice(&self, start: u32, len: u32) -> &[MatchArm] {
        let s = start as usize;
        &self.match_arm_pool[s..s + len as usize]
    }

    pub(crate) fn push_field_expr_slice(&mut self, items: &[(StrId, ExprId)]) -> (u32, u32) {
        let start = u32::try_from(self.field_expr_pool.len()).expect("field expr pool overflow");
        let len = u32::try_from(items.len()).expect("field expr slice too large");
        self.field_expr_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn field_expr_slice(&self, start: u32, len: u32) -> &[(StrId, ExprId)] {
        let s = start as usize;
        &self.field_expr_pool[s..s + len as usize]
    }

    pub(crate) fn push_with_handler_slice(&mut self, items: &[WithHandler]) -> (u32, u32) {
        let start =
            u32::try_from(self.with_handler_pool.len()).expect("with handler pool overflow");
        let len = u32::try_from(items.len()).expect("with handler slice too large");
        self.with_handler_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn with_handler_slice(&self, start: u32, len: u32) -> &[WithHandler] {
        let s = start as usize;
        &self.with_handler_pool[s..s + len as usize]
    }

    pub(crate) fn push_params(&mut self, items: &[ParamNode]) -> (u32, u32) {
        let start = u32::try_from(self.params.len()).expect("param pool overflow");
        let len = u32::try_from(items.len()).expect("param slice too large");
        self.params.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn param_slice(&self, start: u32, len: u32) -> &[ParamNode] {
        let s = start as usize;
        &self.params[s..s + len as usize]
    }

    pub(crate) fn push_lambda(&mut self, node: LambdaNode) -> LambdaId {
        let id = u32::try_from(self.lambdas.len()).expect("lambda pool overflow");
        self.lambdas.push(node);
        LambdaId(id)
    }

    #[inline]
    pub(crate) fn lambda(&self, id: LambdaId) -> LambdaNode {
        self.lambdas[id.0 as usize]
    }

    pub(crate) fn push_pat(&mut self, node: PatNode, pos: Pos) -> PatId {
        let id = u32::try_from(self.pats.len()).expect("pat arena overflow");
        self.pats.push(node);
        self.pat_pos.push(pos);
        PatId(id)
    }

    #[inline]
    pub(crate) fn pat(&self, id: PatId) -> PatNode {
        self.pats[id.0 as usize]
    }

    #[inline]
    pub(crate) fn pat_pos(&self, id: PatId) -> Pos {
        self.pat_pos[id.0 as usize]
    }

    #[cfg_attr(not(test), allow(dead_code))]
    #[inline]
    pub(crate) fn pat_count(&self) -> usize {
        self.pats.len()
    }

    pub(crate) fn push_pat_slice(&mut self, items: &[PatId]) -> (u32, u32) {
        let start = u32::try_from(self.pat_pool.len()).expect("pat pool overflow");
        let len = u32::try_from(items.len()).expect("pat slice too large");
        self.pat_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn pat_slice(&self, start: u32, len: u32) -> &[PatId] {
        let s = start as usize;
        &self.pat_pool[s..s + len as usize]
    }

    pub(crate) fn push_pat_field_slice(&mut self, items: &[(StrId, PatId)]) -> (u32, u32) {
        let start = u32::try_from(self.pat_field_pool.len()).expect("pat field pool overflow");
        let len = u32::try_from(items.len()).expect("pat field slice too large");
        self.pat_field_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn pat_field_slice(&self, start: u32, len: u32) -> &[(StrId, PatId)] {
        let s = start as usize;
        &self.pat_field_pool[s..s + len as usize]
    }

    pub(crate) fn push_hint(&mut self, node: HintNode, pos: Pos) -> HintId {
        let id = u32::try_from(self.hints.len()).expect("hint arena overflow");
        self.hints.push(node);
        self.hint_pos.push(pos);
        HintId(id)
    }

    #[inline]
    pub(crate) fn hint(&self, id: HintId) -> HintNode {
        self.hints[id.0 as usize]
    }

    #[inline]
    pub(crate) fn hint_pos(&self, id: HintId) -> Pos {
        self.hint_pos[id.0 as usize]
    }

    #[cfg_attr(not(test), allow(dead_code))]
    #[inline]
    pub(crate) fn hint_count(&self) -> usize {
        self.hints.len()
    }

    pub(crate) fn push_hint_slice(&mut self, items: &[HintId]) -> (u32, u32) {
        let start = u32::try_from(self.hint_pool.len()).expect("hint pool overflow");
        let len = u32::try_from(items.len()).expect("hint slice too large");
        self.hint_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn hint_slice(&self, start: u32, len: u32) -> &[HintId] {
        let s = start as usize;
        &self.hint_pool[s..s + len as usize]
    }

    pub(crate) fn push_hint_field_slice(&mut self, items: &[(StrId, HintId)]) -> (u32, u32) {
        let start = u32::try_from(self.hint_field_pool.len()).expect("hint field pool overflow");
        let len = u32::try_from(items.len()).expect("hint field slice too large");
        self.hint_field_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn hint_field_slice(&self, start: u32, len: u32) -> &[(StrId, HintId)] {
        let s = start as usize;
        &self.hint_field_pool[s..s + len as usize]
    }

    pub(crate) fn push_enum(
        &mut self,
        name: StrId,
        variants: &[(StrId, Option<HintId>, Pos)],
    ) -> EnumId {
        let variants_start =
            u32::try_from(self.enum_variants.len()).expect("enum variant pool overflow");
        let variants_len = u32::try_from(variants.len()).expect("enum too large");
        self.enum_variants.extend_from_slice(variants);
        let id = u32::try_from(self.enums.len()).expect("enum pool overflow");
        self.enums.push(EnumDef {
            name,
            variants_start,
            variants_len,
        });
        EnumId(id)
    }

    #[inline]
    pub(crate) fn enum_def(&self, id: EnumId) -> EnumDef {
        self.enums[id.0 as usize]
    }

    #[inline]
    pub(crate) fn enum_variants(&self, id: EnumId) -> &[(StrId, Option<HintId>, Pos)] {
        let def = self.enums[id.0 as usize];
        let s = def.variants_start as usize;
        &self.enum_variants[s..s + def.variants_len as usize]
    }

    pub(crate) fn enum_variant_ordinal(&self, id: EnumId, tag: &str) -> Option<u32> {
        self.enum_variants(id)
            .iter()
            .position(|&(v_tag, _, _)| self.str(v_tag) == tag)
            .map(|idx| u32::try_from(idx).expect("enum variant ordinal overflow"))
    }

    pub(crate) fn push_sig_effect(&mut self, node: SigEffectRowNode) -> SigEffectRowId {
        let id = u32::try_from(self.sig_effects.len()).expect("sig effect pool overflow");
        self.sig_effects.push(node);
        SigEffectRowId(id)
    }

    #[inline]
    pub(crate) fn sig_effect(&self, id: SigEffectRowId) -> SigEffectRowNode {
        self.sig_effects[id.0 as usize]
    }

    pub(crate) fn push_sig_io_cap_slice(&mut self, items: &[(StrId, Pos)]) -> (u32, u32) {
        let start = u32::try_from(self.sig_io_caps_pool.len()).expect("sig io cap pool overflow");
        let len = u32::try_from(items.len()).expect("sig io cap slice too large");
        self.sig_io_caps_pool.extend_from_slice(items);
        (start, len)
    }

    #[inline]
    pub(crate) fn sig_io_cap_slice(&self, start: u32, len: u32) -> &[(StrId, Pos)] {
        let s = start as usize;
        &self.sig_io_caps_pool[s..s + len as usize]
    }

    #[inline]
    pub(crate) fn sig_io_caps_all(&self) -> &[(StrId, Pos)] {
        &self.sig_io_caps_pool
    }

    pub(crate) fn pat_is_irrefutable(&self, root: PatId) -> bool {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            match self.pat(id) {
                PatNode::Wild | PatNode::Var(_, _) | PatNode::Unit => {}
                PatNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.pat_slice(start, len));
                }
                PatNode::Record { start, len } => {
                    for &(_, sub) in self.pat_field_slice(start, len) {
                        stack.push(sub);
                    }
                }
                PatNode::Variant {
                    enum_id, payload, ..
                } => {
                    if self.enum_def(enum_id).variants_len != 1 {
                        return false;
                    }
                    if let Some(sub) = payload {
                        stack.push(sub);
                    }
                }
                PatNode::As(_, _, inner) => stack.push(inner),
                _ => return false,
            }
        }
        true
    }

    pub(crate) fn pat_check_unique_vars(&self, roots: &[PatId]) -> Result<(), Diagnostic> {
        let mut seen: BTreeSet<StrId> = BTreeSet::new();
        let mut stack: Vec<PatId> = roots.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            match self.pat(id) {
                PatNode::Var(name, _) => {
                    if !seen.insert(name) {
                        return Err(Diagnostic::new(
                            format!("duplicate variable `{}` in pattern", self.str(name)),
                            self.pat_pos(id),
                        ));
                    }
                }
                PatNode::Cons(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                PatNode::Some(inner) | PatNode::Ok(inner) | PatNode::Err(inner) => {
                    stack.push(inner)
                }
                PatNode::Tuple { start, len } => {
                    for &p in self.pat_slice(start, len).iter().rev() {
                        stack.push(p);
                    }
                }
                PatNode::Record { start, len } => {
                    for &(_, p) in self.pat_field_slice(start, len).iter().rev() {
                        stack.push(p);
                    }
                }
                PatNode::Variant {
                    payload: Some(inner),
                    ..
                } => stack.push(inner),
                PatNode::As(name, _, inner) => {
                    if !seen.insert(name) {
                        return Err(Diagnostic::new(
                            format!("duplicate variable `{}` in pattern", self.str(name)),
                            self.pat_pos(id),
                        ));
                    }
                    stack.push(inner);
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn pat_collect_var_set(&self, root: PatId) -> BTreeSet<(StrId, SymbolOrigin)> {
        let mut vars = BTreeSet::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            match self.pat(id) {
                PatNode::Var(name, origin) => {
                    vars.insert((name, origin));
                }
                PatNode::Cons(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                PatNode::Some(inner) | PatNode::Ok(inner) | PatNode::Err(inner) => {
                    stack.push(inner)
                }
                PatNode::Tuple { start, len } | PatNode::Or { start, len } => {
                    for &p in self.pat_slice(start, len).iter().rev() {
                        stack.push(p);
                    }
                }
                PatNode::Record { start, len } => {
                    for &(_, p) in self.pat_field_slice(start, len).iter().rev() {
                        stack.push(p);
                    }
                }
                PatNode::Variant {
                    payload: Some(inner),
                    ..
                } => stack.push(inner),
                PatNode::As(name, origin, inner) => {
                    vars.insert((name, origin));
                    stack.push(inner);
                }
                _ => {}
            }
        }
        vars
    }

    pub(crate) fn pat_check_or_vars(&self, alts: &[PatId]) -> Result<(), Diagnostic> {
        let Some((&first, rest)) = alts.split_first() else {
            return Ok(());
        };
        self.pat_check_unique_vars(&[first])?;
        let first_vars = self.pat_collect_var_set(first);
        for &alt in rest {
            self.pat_check_unique_vars(&[alt])?;
            let alt_vars = self.pat_collect_var_set(alt);
            if alt_vars != first_vars {
                if let Some(&(missing, _)) = first_vars.difference(&alt_vars).next() {
                    return Err(Diagnostic::new(
                        format!(
                            "or-pattern alternative is missing variable `{}` bound in earlier alternative",
                            self.str(missing)
                        ),
                        self.pat_pos(alt),
                    ));
                }
                if let Some(&(extra, _)) = alt_vars.difference(&first_vars).next() {
                    return Err(Diagnostic::new(
                        format!(
                            "or-pattern alternative binds variable `{}` not bound in earlier alternative",
                            self.str(extra)
                        ),
                        self.pat_pos(alt),
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn hint_contains_open_record(
        &self,
        root: HintId,
        alias_has_open: impl Fn(&str) -> bool,
    ) -> bool {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            match self.hint(id) {
                HintNode::OpenRecord { .. } => return true,
                HintNode::Alias(name) => {
                    if alias_has_open(self.str(name)) {
                        return true;
                    }
                }
                HintNode::Option(h) | HintNode::List(h) | HintNode::Set(h) => stack.push(h),
                HintNode::Map(k, v) | HintNode::Result(k, v) => {
                    stack.push(v);
                    stack.push(k);
                }
                HintNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.hint_slice(start, len));
                }
                HintNode::Record { start, len } => {
                    for &(_, v) in self.hint_field_slice(start, len) {
                        stack.push(v);
                    }
                }
                HintNode::Pipe(h) => stack.push(h),
                HintNode::Fn {
                    args_start,
                    args_len,
                    ret,
                    ..
                } => {
                    stack.push(ret);
                    stack.extend_from_slice(self.hint_slice(args_start, args_len));
                }
                HintNode::Int
                | HintNode::Float
                | HintNode::Text
                | HintNode::Bool
                | HintNode::Char
                | HintNode::Unit
                | HintNode::Bytes
                | HintNode::Dyn
                | HintNode::Var(_) => {}
            }
        }
        false
    }

    pub(crate) fn hint_is_concrete_boundary(
        &self,
        root: HintId,
        alias_is_concrete: impl Fn(&str) -> bool,
    ) -> bool {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            match self.hint(id) {
                HintNode::Int
                | HintNode::Float
                | HintNode::Text
                | HintNode::Bool
                | HintNode::Unit
                | HintNode::Bytes
                | HintNode::Dyn => {}
                HintNode::Char
                | HintNode::Var(_)
                | HintNode::OpenRecord { .. }
                | HintNode::Fn { .. }
                | HintNode::Pipe(_) => return false,
                HintNode::Alias(name) => {
                    if !alias_is_concrete(self.str(name)) {
                        return false;
                    }
                }
                HintNode::Option(h) | HintNode::List(h) | HintNode::Set(h) => stack.push(h),
                HintNode::Map(k, v) | HintNode::Result(k, v) => {
                    stack.push(v);
                    stack.push(k);
                }
                HintNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.hint_slice(start, len));
                }
                HintNode::Record { start, len } => {
                    for &(_, v) in self.hint_field_slice(start, len) {
                        stack.push(v);
                    }
                }
            }
        }
        true
    }

    pub(crate) fn hint_collect_vars(
        &self,
        roots: &[HintId],
        type_vars: &mut BTreeSet<StrId>,
        eff_vars: &mut BTreeSet<StrId>,
    ) {
        let mut stack: Vec<HintId> = roots.to_vec();
        while let Some(id) = stack.pop() {
            match self.hint(id) {
                HintNode::Var(name) => {
                    type_vars.insert(name);
                }
                HintNode::Option(h) | HintNode::List(h) | HintNode::Set(h) => stack.push(h),
                HintNode::Map(k, v) | HintNode::Result(k, v) => {
                    stack.push(v);
                    stack.push(k);
                }
                HintNode::Tuple { start, len } => {
                    stack.extend_from_slice(self.hint_slice(start, len));
                }
                HintNode::Record { start, len } | HintNode::OpenRecord { start, len } => {
                    for &(_, v) in self.hint_field_slice(start, len) {
                        stack.push(v);
                    }
                }
                HintNode::Pipe(h) => stack.push(h),
                HintNode::Fn {
                    args_start,
                    args_len,
                    ret,
                    eff,
                } => {
                    if let Some(tail) = self.sig_effect(eff).tail {
                        eff_vars.insert(tail);
                    }
                    stack.push(ret);
                    stack.extend_from_slice(self.hint_slice(args_start, args_len));
                }
                HintNode::Int
                | HintNode::Float
                | HintNode::Text
                | HintNode::Bool
                | HintNode::Char
                | HintNode::Unit
                | HintNode::Bytes
                | HintNode::Dyn
                | HintNode::Alias(_) => {}
            }
        }
    }
}

#[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedAlias {
    Closed(TypeId),
    Open(HintId),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct AliasMeta {
    #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
    pub(crate) resolved: ResolvedAlias,
    pub(crate) has_open: bool,
    #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
    pub(crate) first_forbidden: Option<&'static str>,
    #[cfg_attr(not(feature = "modules"), allow(dead_code))]
    pub(crate) is_concrete_boundary: bool,
    pub(crate) is_key_type: bool,
    #[cfg_attr(not(any(feature = "modules", feature = "include")), allow(dead_code))]
    pub(crate) is_ord_type: bool,
}

#[derive(Clone, Default)]
pub(crate) struct ResolvedTypes {
    pub(crate) aliases: BTreeMap<StrId, AliasMeta>,
    pub(crate) script_opaque_inners: BTreeMap<StrId, TypeId>,
}

impl ResolvedTypes {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn script_opaque_inner(&self, name: StrId) -> Option<TypeId> {
        self.script_opaque_inners.get(&name).copied()
    }

    pub(crate) fn alias_has_open(&self, name: StrId) -> bool {
        self.aliases.get(&name).is_some_and(|m| m.has_open)
    }

    #[cfg(all(test, feature = "modules"))]
    pub(crate) fn alias_closed_type(&self, name: StrId) -> Option<TypeId> {
        match self.aliases.get(&name)?.resolved {
            ResolvedAlias::Closed(id) => Some(id),
            ResolvedAlias::Open(_) => None,
        }
    }

    pub(crate) fn alias_is_concrete_boundary(&self, name: StrId) -> bool {
        self.aliases
            .get(&name)
            .is_some_and(|m| m.is_concrete_boundary)
    }

    pub(crate) fn alias_is_key_type(&self, name: StrId) -> bool {
        self.aliases.get(&name).is_some_and(|m| m.is_key_type)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn resolve_hint_to_type(
        &self,
        hint_ir: &IrArena,
        alias_ir: &IrArena,
        root: HintId,
        arena: &mut TypeArena,
        fresh_var: &mut impl FnMut() -> u32,
    ) -> Result<TypeId, Diagnostic> {
        let mut closed_memo: BTreeMap<StrId, TypeId> = BTreeMap::new();
        let mut none = crate::budget::CompileBudgetGuard::new(None);
        resolve_hint_into_arena(
            hint_ir,
            alias_ir,
            self,
            root,
            arena,
            &mut closed_memo,
            fresh_var,
            &mut none,
        )
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
#[derive(Copy, Clone)]
struct HintEval {
    ty: TypeId,
    has_open: bool,
    first_forbidden: Option<&'static str>,
    is_concrete_boundary: bool,
    is_key_type: bool,
    is_ord_type: bool,
}

#[cfg(any(feature = "modules", feature = "include"))]
impl HintEval {
    fn scalar(
        ty: TypeId,
        is_concrete_boundary: bool,
        is_key_type: bool,
        is_ord_type: bool,
    ) -> Self {
        Self {
            ty,
            has_open: false,
            first_forbidden: None,
            is_concrete_boundary,
            is_key_type,
            is_ord_type,
        }
    }
}

#[cfg(any(feature = "modules", feature = "include"))]
enum DefResolveFrame {
    EnterAlias {
        name: StrId,
        use_pos: Pos,
        owner: Option<String>,
    },
    ExitAlias {
        name: StrId,
        rhs: HintId,
    },
    ExitScriptOpaque {
        name: StrId,
        key: bool,
        ord: bool,
        pos: Pos,
        owner: String,
    },
    EnterHint {
        hint: HintId,
        owner: String,
    },
    ExitHint {
        hint: HintId,
        owner: String,
    },
    ExitEnum {
        enum_id: EnumId,
        name: StrId,
        key: bool,
        ord: bool,
    },
    CheckVariantPayload {
        enum_name: StrId,
        tag: StrId,
        payload_pos: Pos,
        owner: String,
        enum_key: bool,
        enum_ord: bool,
    },
}

#[cfg(any(feature = "modules", feature = "include"))]
#[derive(Copy, Clone)]
enum VisitState {
    Visiting,
    Done(AliasMeta),
}

#[cfg(any(feature = "modules", feature = "include"))]
pub(crate) fn resolve_type_defs_on_arena(
    ir: &IrArena,
    arena: &mut TypeArena,
    permissive: bool,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<ResolvedTypes, Diagnostic> {
    let mut states: BTreeMap<StrId, VisitState> = BTreeMap::new();
    let mut script_opaque_inners: BTreeMap<StrId, TypeId> = BTreeMap::new();
    let mut frames: Vec<DefResolveFrame> = Vec::new();
    let mut vals: Vec<HintEval> = Vec::new();

    for (&name, entry) in &ir.type_defs {
        if matches!(states.get(&name), Some(VisitState::Done(_))) {
            continue;
        }
        let (use_pos, entry_src) = match entry {
            TypeDefEntry::Alias { pos, source, .. }
            | TypeDefEntry::ScriptOpaque { pos, source, .. }
            | TypeDefEntry::Enum { pos, source, .. } => (*pos, source.as_str()),
            TypeDefEntry::Opaque { .. } => (Pos::default(), ""),
        };
        frames.push(DefResolveFrame::EnterAlias {
            name,
            use_pos,
            owner: None,
        });
        while let Some(frame) = frames.pop() {
            if let Some(limit) = arena.max_nodes() {
                if arena.exceeds_max_nodes() || frames.len() > limit.saturating_mul(4) {
                    return Err(Diagnostic::new(
                        format!("declaration exceeds maximum type nodes ({limit})"),
                        use_pos,
                    )
                    .with_source(entry_src));
                }
            }
            arena.charge_budget(budget).map_err(|_| {
                Diagnostic::new("declaration exceeds compile memory budget", use_pos)
                    .with_kind(crate::diag::DiagnosticKind::Limit)
                    .with_source(entry_src)
            })?;
            match frame {
                DefResolveFrame::EnterAlias {
                    name,
                    use_pos,
                    owner,
                } => {
                    if !permissive {
                        if let (Some(owner_src), Some(entry)) =
                            (owner.as_deref(), ir.type_defs.get(&name))
                        {
                            let private_src = match entry {
                                TypeDefEntry::Alias {
                                    private: true,
                                    source,
                                    ..
                                }
                                | TypeDefEntry::Enum {
                                    private: true,
                                    source,
                                    ..
                                } if !source.is_empty() && source.as_str() != owner_src => {
                                    Some(source.as_str())
                                }
                                _ => None,
                            };
                            if let Some(def_src) = private_src {
                                return Err(Diagnostic::new(
                                    format!("type `{}` is private to `{def_src}`", ir.str(name)),
                                    use_pos,
                                )
                                .with_source_if_none(owner_src));
                            }
                        }
                    }
                    if let Some(st) = states.get(&name).copied() {
                        match st {
                            VisitState::Done(meta) => {
                                let ty = match meta.resolved {
                                    ResolvedAlias::Closed(id) => id,
                                    ResolvedAlias::Open(_) => TypeId::UNIT,
                                };
                                vals.push(HintEval {
                                    ty,
                                    has_open: meta.has_open,
                                    first_forbidden: meta.first_forbidden,
                                    is_concrete_boundary: meta.is_concrete_boundary,
                                    is_key_type: meta.is_key_type,
                                    is_ord_type: meta.is_ord_type,
                                });
                                continue;
                            }
                            VisitState::Visiting => {
                                let mut d = Diagnostic::new(
                                    format!("cyclic type definition `{}`", ir.str(name)),
                                    use_pos,
                                );
                                if let Some(src) = owner.as_deref() {
                                    d = d.with_source_if_none(src);
                                }
                                return Err(d);
                            }
                        }
                    }
                    let Some(entry) = ir.type_defs.get(&name) else {
                        if permissive {
                            vals.push(HintEval::scalar(TypeId::UNIT, true, false, false));
                            continue;
                        }
                        let mut d =
                            Diagnostic::new(format!("unknown type `{}`", ir.str(name)), use_pos);
                        if let Some(src) = owner.as_deref() {
                            d = d.with_source_if_none(src);
                        }
                        return Err(d);
                    };
                    states.insert(name, VisitState::Visiting);
                    match entry {
                        TypeDefEntry::Alias { rhs, source, .. } => {
                            frames.push(DefResolveFrame::ExitAlias { name, rhs: *rhs });
                            frames.push(DefResolveFrame::EnterHint {
                                hint: *rhs,
                                owner: source.clone(),
                            });
                        }
                        TypeDefEntry::ScriptOpaque {
                            underlying,
                            key,
                            ord,
                            pos,
                            source,
                        } => {
                            frames.push(DefResolveFrame::ExitScriptOpaque {
                                name,
                                key: *key,
                                ord: *ord,
                                pos: *pos,
                                owner: source.clone(),
                            });
                            frames.push(DefResolveFrame::EnterHint {
                                hint: *underlying,
                                owner: source.clone(),
                            });
                        }
                        TypeDefEntry::Enum {
                            enum_id,
                            key,
                            ord,
                            source,
                            ..
                        } => {
                            let enum_id = *enum_id;
                            let variants = ir.enum_variants(enum_id);
                            frames.push(DefResolveFrame::ExitEnum {
                                enum_id,
                                name,
                                key: *key,
                                ord: *ord,
                            });
                            for &(tag, payload, payload_pos) in variants.iter().rev() {
                                if let Some(p_hint) = payload {
                                    frames.push(DefResolveFrame::CheckVariantPayload {
                                        enum_name: name,
                                        tag,
                                        payload_pos,
                                        owner: source.clone(),
                                        enum_key: *key,
                                        enum_ord: *ord,
                                    });
                                    frames.push(DefResolveFrame::EnterHint {
                                        hint: p_hint,
                                        owner: source.clone(),
                                    });
                                }
                            }
                        }
                        TypeDefEntry::Opaque { key, ord } => {
                            let opaque_name = arena.intern_arc_name(ir.str_arc(name));
                            let ty = arena.intern_opaque(opaque_name);
                            let meta = AliasMeta {
                                resolved: ResolvedAlias::Closed(ty),
                                has_open: false,
                                first_forbidden: None,
                                is_concrete_boundary: true,
                                is_key_type: *key,
                                is_ord_type: *ord,
                            };
                            states.insert(name, VisitState::Done(meta));
                            vals.push(HintEval::scalar(ty, true, *key, *ord));
                        }
                    }
                }
                DefResolveFrame::ExitAlias { name, rhs } => {
                    let ev = vals.pop().expect("alias eval");
                    let resolved = if ev.has_open {
                        ResolvedAlias::Open(rhs)
                    } else {
                        ResolvedAlias::Closed(ev.ty)
                    };
                    let meta = AliasMeta {
                        resolved,
                        has_open: ev.has_open,
                        first_forbidden: ev.first_forbidden,
                        is_concrete_boundary: ev.is_concrete_boundary,
                        is_key_type: ev.is_key_type,
                        is_ord_type: ev.is_ord_type,
                    };
                    states.insert(name, VisitState::Done(meta));
                    vals.push(ev);
                }
                DefResolveFrame::ExitScriptOpaque {
                    name,
                    key,
                    ord,
                    pos,
                    owner,
                } => {
                    let ev = vals.pop().expect("script opaque eval");
                    if !permissive && key && !ev.is_key_type {
                        return Err(Diagnostic::new(
                            format!(
                                "opaque type `{}` cannot use `^:key`: underlying type is not a valid key type",
                                ir.str(name)
                            ),
                            pos,
                        )
                        .with_source_if_none(&owner));
                    }
                    if !permissive && ord && !ev.is_ord_type {
                        return Err(Diagnostic::new(
                            format!(
                                "opaque type `{}` cannot use `^:ord`: underlying type does not support ordering",
                                ir.str(name)
                            ),
                            pos,
                        )
                        .with_source_if_none(&owner));
                    }
                    let opaque_name = arena.intern_arc_name(ir.str_arc(name));
                    let ty = arena.intern_opaque(opaque_name);
                    let is_concrete_boundary = ev.is_concrete_boundary && !ev.has_open;
                    if is_concrete_boundary {
                        script_opaque_inners.insert(name, ev.ty);
                    }
                    let meta = AliasMeta {
                        resolved: ResolvedAlias::Closed(ty),
                        has_open: false,
                        first_forbidden: None,
                        is_concrete_boundary,
                        is_key_type: key,
                        is_ord_type: ord,
                    };
                    states.insert(name, VisitState::Done(meta));
                    vals.push(HintEval::scalar(ty, is_concrete_boundary, key, ord));
                }
                DefResolveFrame::CheckVariantPayload {
                    enum_name,
                    tag,
                    payload_pos,
                    owner,
                    enum_key,
                    enum_ord,
                } => {
                    let ev = *vals.last().expect("variant payload eval");
                    if let Some(what) = ev.first_forbidden {
                        return Err(Diagnostic::new(
                            format!(
                                "defdata variant `{}/{}` payload cannot contain `{what}`",
                                ir.str(enum_name),
                                ir.str(tag)
                            ),
                            payload_pos,
                        )
                        .with_source(owner.as_str()));
                    }
                    if !permissive && enum_key && !ev.is_key_type {
                        return Err(Diagnostic::new(
                            format!(
                                "defdata `{}` cannot use `^:key`: variant `{}` payload is not a valid key type",
                                ir.str(enum_name),
                                ir.str(tag)
                            ),
                            payload_pos,
                        )
                        .with_source_if_none(&owner));
                    }
                    if !permissive && enum_ord && !ev.is_ord_type {
                        return Err(Diagnostic::new(
                            format!(
                                "defdata `{}` cannot use `^:ord`: variant `{}` payload does not support ordering",
                                ir.str(enum_name),
                                ir.str(tag)
                            ),
                            payload_pos,
                        )
                        .with_source_if_none(&owner));
                    }
                }
                DefResolveFrame::ExitEnum {
                    enum_id,
                    name,
                    key,
                    ord,
                } => {
                    let variants = ir.enum_variants(enum_id);
                    let payload_count = variants.iter().filter(|(_, p, _)| p.is_some()).count();
                    let start = vals.len() - payload_count;
                    let payload_evals: Vec<HintEval> = vals.drain(start..).collect();
                    let mut pi = 0usize;
                    let mut arena_variants = Vec::with_capacity(variants.len());
                    let mut all_concrete = true;
                    for &(tag, payload, _) in variants {
                        let tag_name = arena.intern_arc_name(ir.str_arc(tag));
                        if payload.is_some() {
                            let ev = payload_evals[pi];
                            pi += 1;
                            all_concrete &= ev.is_concrete_boundary;
                            arena_variants.push((tag_name, ev.ty.0));
                        } else {
                            arena_variants.push((tag_name, NO_PAYLOAD));
                        }
                    }
                    heapsort_by(&mut arena_variants, |a, b| {
                        arena.name(a.0).cmp(arena.name(b.0))
                    });
                    let enum_name_id = arena.intern_arc_name(ir.str_arc(name));
                    let ty = arena.intern_enum_sorted(enum_name_id, &arena_variants);
                    let meta = AliasMeta {
                        resolved: ResolvedAlias::Closed(ty),
                        has_open: false,
                        first_forbidden: None,
                        is_concrete_boundary: all_concrete,
                        is_key_type: key,
                        is_ord_type: ord,
                    };
                    states.insert(name, VisitState::Done(meta));
                    vals.push(HintEval::scalar(ty, all_concrete, key, ord));
                }
                DefResolveFrame::EnterHint { hint, owner } => match ir.hint(hint) {
                    HintNode::Int => vals.push(HintEval::scalar(TypeId::INT, true, true, true)),
                    HintNode::Float => {
                        vals.push(HintEval::scalar(TypeId::FLOAT, true, false, true))
                    }
                    HintNode::Text => vals.push(HintEval::scalar(TypeId::TEXT, true, true, true)),
                    HintNode::Bool => vals.push(HintEval::scalar(TypeId::BOOL, true, true, true)),
                    HintNode::Char => vals.push(HintEval::scalar(TypeId::CHAR, false, false, true)),
                    HintNode::Unit => vals.push(HintEval::scalar(TypeId::UNIT, true, false, false)),
                    HintNode::Bytes => vals.push(HintEval::scalar(TypeId::BYTES, true, true, true)),
                    HintNode::Dyn => vals.push(HintEval::scalar(TypeId::DYN, true, false, false)),
                    HintNode::Var(_) => {
                        vals.push(HintEval::scalar(TypeId::UNIT, false, false, false))
                    }
                    HintNode::Alias(alias_name) => {
                        frames.push(DefResolveFrame::EnterAlias {
                            name: alias_name,
                            use_pos: ir.hint_pos(hint),
                            owner: Some(owner),
                        });
                    }
                    HintNode::Option(inner) | HintNode::List(inner) | HintNode::Set(inner) => {
                        frames.push(DefResolveFrame::ExitHint {
                            hint,
                            owner: owner.clone(),
                        });
                        frames.push(DefResolveFrame::EnterHint { hint: inner, owner });
                    }
                    HintNode::Pipe(inner) => {
                        frames.push(DefResolveFrame::ExitHint {
                            hint,
                            owner: owner.clone(),
                        });
                        frames.push(DefResolveFrame::EnterHint { hint: inner, owner });
                    }
                    HintNode::Map(k, v) | HintNode::Result(k, v) => {
                        frames.push(DefResolveFrame::ExitHint {
                            hint,
                            owner: owner.clone(),
                        });
                        frames.push(DefResolveFrame::EnterHint {
                            hint: v,
                            owner: owner.clone(),
                        });
                        frames.push(DefResolveFrame::EnterHint { hint: k, owner });
                    }
                    HintNode::Tuple { start, len } => {
                        frames.push(DefResolveFrame::ExitHint {
                            hint,
                            owner: owner.clone(),
                        });
                        for &elem in ir.hint_slice(start, len).iter().rev() {
                            frames.push(DefResolveFrame::EnterHint {
                                hint: elem,
                                owner: owner.clone(),
                            });
                        }
                    }
                    HintNode::Record { start, len } | HintNode::OpenRecord { start, len } => {
                        frames.push(DefResolveFrame::ExitHint {
                            hint,
                            owner: owner.clone(),
                        });
                        for &(_, v) in ir.hint_field_slice(start, len).iter().rev() {
                            frames.push(DefResolveFrame::EnterHint {
                                hint: v,
                                owner: owner.clone(),
                            });
                        }
                    }
                    HintNode::Fn {
                        args_start,
                        args_len,
                        ret,
                        eff,
                    } => {
                        frames.push(DefResolveFrame::ExitHint {
                            hint,
                            owner: owner.clone(),
                        });
                        let eff_node = ir.sig_effect(eff);
                        for &ft in ir
                            .hint_slice(eff_node.fails_start, eff_node.fails_len)
                            .iter()
                            .rev()
                        {
                            frames.push(DefResolveFrame::EnterHint {
                                hint: ft,
                                owner: owner.clone(),
                            });
                        }
                        frames.push(DefResolveFrame::EnterHint {
                            hint: ret,
                            owner: owner.clone(),
                        });
                        for &a in ir.hint_slice(args_start, args_len).iter().rev() {
                            frames.push(DefResolveFrame::EnterHint {
                                hint: a,
                                owner: owner.clone(),
                            });
                        }
                    }
                },
                DefResolveFrame::ExitHint { hint, owner } => match ir.hint(hint) {
                    HintNode::Option(_) => {
                        let inner = vals.pop().expect("option eval");
                        let ty = if inner.has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_option(inner.ty)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open: inner.has_open,
                            first_forbidden: inner.first_forbidden,
                            is_concrete_boundary: inner.is_concrete_boundary,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Result(_, _) => {
                        let err = vals.pop().expect("result err eval");
                        let ok = vals.pop().expect("result ok eval");
                        let has_open = ok.has_open || err.has_open;
                        let ty = if has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_result(ok.ty, err.ty)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open,
                            first_forbidden: ok.first_forbidden.or(err.first_forbidden),
                            is_concrete_boundary: ok.is_concrete_boundary
                                && err.is_concrete_boundary,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::List(_) => {
                        let inner = vals.pop().expect("list eval");
                        let ty = if inner.has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_list(inner.ty)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open: inner.has_open,
                            first_forbidden: inner.first_forbidden,
                            is_concrete_boundary: inner.is_concrete_boundary,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Set(k_id) => {
                        let k = vals.pop().expect("set eval");
                        if !permissive && !k.is_key_type {
                            return Err(Diagnostic::new(
                                "set element type hint must be int, bool, or text",
                                ir.hint_pos(k_id),
                            )
                            .with_source_if_none(&owner));
                        }
                        let ty = if k.has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_set(k.ty)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open: k.has_open,
                            first_forbidden: k.first_forbidden,
                            is_concrete_boundary: k.is_concrete_boundary,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Map(k_id, _) => {
                        let v = vals.pop().expect("map val eval");
                        let k = vals.pop().expect("map key eval");
                        if !permissive && !k.is_key_type {
                            return Err(Diagnostic::new(
                                "map key type hint must be int, bool, or text",
                                ir.hint_pos(k_id),
                            )
                            .with_source_if_none(&owner));
                        }
                        let has_open = k.has_open || v.has_open;
                        let ty = if has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_map(k.ty, v.ty)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open,
                            first_forbidden: k.first_forbidden.or(v.first_forbidden),
                            is_concrete_boundary: k.is_concrete_boundary && v.is_concrete_boundary,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Tuple { len, .. } => {
                        let n = len as usize;
                        let start = vals.len() - n;
                        let elems: Vec<HintEval> = vals.drain(start..).collect();
                        let mut has_open = false;
                        let mut first_forbidden = None;
                        let mut concrete = true;
                        let mut ids = Vec::with_capacity(n);
                        for e in elems {
                            has_open |= e.has_open;
                            first_forbidden = first_forbidden.or(e.first_forbidden);
                            concrete &= e.is_concrete_boundary;
                            ids.push(e.ty);
                        }
                        let ty = if has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_tuple(&ids)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open,
                            first_forbidden,
                            is_concrete_boundary: concrete,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Record { start, len } => {
                        let n = len as usize;
                        let drain_start = vals.len() - n;
                        let field_evals: Vec<HintEval> = vals.drain(drain_start..).collect();
                        let field_defs = ir.hint_field_slice(start, len);
                        let mut has_open = false;
                        let mut first_forbidden = None;
                        let mut concrete = true;
                        let mut fields = Vec::with_capacity(n);
                        for (&(k, _), ev) in field_defs.iter().zip(field_evals) {
                            has_open |= ev.has_open;
                            first_forbidden = first_forbidden.or(ev.first_forbidden);
                            concrete &= ev.is_concrete_boundary;
                            let name_id = arena.intern_arc_name(ir.str_arc(k));
                            fields.push((name_id, ev.ty));
                        }
                        let ty = if has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_record(&fields, None)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open,
                            first_forbidden,
                            is_concrete_boundary: concrete,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::OpenRecord { len, .. } => {
                        let n = len as usize;
                        let drain_start = vals.len() - n;
                        vals.drain(drain_start..);
                        vals.push(HintEval {
                            ty: TypeId::UNIT,
                            has_open: true,
                            first_forbidden: Some("(open ...)"),
                            is_concrete_boundary: false,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Pipe(_) => {
                        let inner = vals.pop().expect("pipe eval");
                        let ty = if inner.has_open {
                            TypeId::UNIT
                        } else {
                            arena.intern_pipe(inner.ty, crate::types::EffectRowId::PURE)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open: inner.has_open,
                            first_forbidden: Some("(pipe ...)"),
                            is_concrete_boundary: false,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    HintNode::Fn {
                        args_len, ret, eff, ..
                    } => {
                        let eff_node = ir.sig_effect(eff);
                        let fn_fail_len = eff_node.fails_len as usize;
                        let fail_start = vals.len() - fn_fail_len;
                        let fail_evals: Vec<HintEval> = vals.drain(fail_start..).collect();
                        let ret_eval = vals.pop().expect("fn ret eval");
                        let arg_start = vals.len() - args_len as usize;
                        let arg_evals: Vec<HintEval> = vals.drain(arg_start..).collect();
                        if !permissive && ret_eval.has_open {
                            return Err(Diagnostic::new(
                                "function return type cannot contain `(open ...)`",
                                ir.hint_pos(ret),
                            )
                            .with_source_if_none(&owner));
                        }
                        let mut fail_tys = Vec::with_capacity(fail_evals.len());
                        for (fe, &fid) in fail_evals
                            .iter()
                            .zip(ir.hint_slice(eff_node.fails_start, eff_node.fails_len))
                        {
                            if !permissive && !fe.is_concrete_boundary {
                                return Err(Diagnostic::new(
                                    "`(fail T)` in effect row requires a concrete boundary type",
                                    ir.hint_pos(fid),
                                )
                                .with_source_if_none(&owner));
                            }
                            if !permissive && fail_tys.contains(&fe.ty) {
                                return Err(Diagnostic::new(
                                    "duplicate `fail` effect in effect row",
                                    ir.hint_pos(fid),
                                )
                                .with_source_if_none(&owner));
                            }
                            fail_tys.push(fe.ty);
                        }
                        let has_open = ret_eval.has_open || arg_evals.iter().any(|e| e.has_open);
                        let ty = if has_open {
                            TypeId::UNIT
                        } else {
                            let io_caps: BTreeSet<String> = ir
                                .sig_io_cap_slice(eff_node.io_caps_start, eff_node.io_caps_len)
                                .iter()
                                .map(|&(cap, _)| ir.str(cap).to_string())
                                .collect();
                            let row = crate::types::ArenaEffectRow {
                                io_untagged: eff_node.io_untagged,
                                io_opaque_caps: io_caps.clone(),
                                io_caps,
                                io_origin: None,
                                io_cap_origins: BTreeMap::new(),
                                io_cap_ops: BTreeMap::new(),
                                fails: fail_tys
                                    .into_iter()
                                    .map(|ty| crate::types::ArenaFailEffect { ty, origin: None })
                                    .collect(),
                                tail: None,
                                tail_origin: None,
                            };
                            let eff_id = arena.intern_effect_row(row);
                            let arg_tys: Vec<TypeId> = arg_evals.iter().map(|e| e.ty).collect();
                            arena.intern_fn(&arg_tys, ret_eval.ty, eff_id)
                        };
                        vals.push(HintEval {
                            ty,
                            has_open,
                            first_forbidden: Some("(fn ...)"),
                            is_concrete_boundary: false,
                            is_key_type: false,
                            is_ord_type: false,
                        });
                    }
                    _ => unreachable!(),
                },
            }
        }
        if let Some(limit) = arena.max_nodes() {
            if arena.exceeds_max_nodes() {
                return Err(Diagnostic::new(
                    format!("declaration exceeds maximum type nodes ({limit})"),
                    use_pos,
                )
                .with_source(entry_src));
            }
        }
        arena.charge_budget(budget).map_err(|_| {
            Diagnostic::new("declaration exceeds compile memory budget", use_pos)
                .with_kind(crate::diag::DiagnosticKind::Limit)
                .with_source(entry_src)
        })?;
        vals.clear();
    }

    let mut aliases = BTreeMap::new();
    for (name, st) in states {
        if let VisitState::Done(meta) = st {
            aliases.insert(name, meta);
        }
    }
    Ok(ResolvedTypes {
        aliases,
        script_opaque_inners,
    })
}

#[derive(Copy, Clone)]
enum HintSource {
    Local,
    Alias,
}

enum HintToTypeFrame {
    Enter { src: HintSource, hint: HintId },
    Exit { src: HintSource, hint: HintId },
    FinishClosedAlias(StrId),
    FinishEnum { enum_id: EnumId, name: StrId },
}

pub(crate) fn check_arena_budget(
    arena: &mut TypeArena,
    frames_len: usize,
    pos: Pos,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<(), Diagnostic> {
    if let Some(limit) = arena.max_nodes() {
        if arena.exceeds_max_nodes() || frames_len > limit.saturating_mul(4) {
            return Err(Diagnostic::new(
                format!("declaration exceeds maximum type nodes ({limit})"),
                pos,
            )
            .with_kind(crate::diag::DiagnosticKind::Limit));
        }
    }
    arena.charge_budget(budget).map_err(|_| {
        Diagnostic::new("declaration exceeds compile memory budget", pos)
            .with_kind(crate::diag::DiagnosticKind::Limit)
    })?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_hint_into_arena(
    hint_ir: &IrArena,
    alias_ir: &IrArena,
    resolved: &ResolvedTypes,
    root: HintId,
    arena: &mut TypeArena,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    fresh_var: &mut impl FnMut() -> u32,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<TypeId, Diagnostic> {
    let root_pos = hint_ir.hint_pos(root);
    let mut frames = vec![HintToTypeFrame::Enter {
        src: HintSource::Local,
        hint: root,
    }];
    let mut vals: Vec<TypeId> = Vec::new();

    while let Some(frame) = frames.pop() {
        check_arena_budget(arena, frames.len(), root_pos, budget)?;
        match frame {
            HintToTypeFrame::Enter { src, hint } => {
                let ir = match src {
                    HintSource::Local => hint_ir,
                    HintSource::Alias => alias_ir,
                };
                match ir.hint(hint) {
                    HintNode::Int => vals.push(TypeId::INT),
                    HintNode::Float => vals.push(TypeId::FLOAT),
                    HintNode::Text => vals.push(TypeId::TEXT),
                    HintNode::Bool => vals.push(TypeId::BOOL),
                    HintNode::Char => vals.push(TypeId::CHAR),
                    HintNode::Unit => vals.push(TypeId::UNIT),
                    HintNode::Bytes => vals.push(TypeId::BYTES),
                    HintNode::Dyn => vals.push(TypeId::DYN),
                    HintNode::Var(_) => {
                        unreachable!("resolve_hint_into_arena expects concrete hint")
                    }
                    HintNode::Alias(name_id) => {
                        let name_str = ir.str(name_id);
                        let Some(alias_name_id) = alias_ir.lookup_str(name_str) else {
                            return Err(Diagnostic::new(
                                format!("unknown type `{name_str}`"),
                                ir.hint_pos(hint),
                            ));
                        };
                        let is_open = resolved.alias_has_open(alias_name_id);
                        if !is_open {
                            if let Some(&cached) = closed_memo.get(&alias_name_id) {
                                vals.push(cached);
                                continue;
                            }
                        }
                        let Some(entry) = alias_ir.type_defs.get(&alias_name_id) else {
                            return Err(Diagnostic::new(
                                format!("unknown type `{name_str}`"),
                                ir.hint_pos(hint),
                            ));
                        };
                        match entry {
                            TypeDefEntry::Alias { rhs, .. } => {
                                if !is_open {
                                    frames.push(HintToTypeFrame::FinishClosedAlias(alias_name_id));
                                }
                                frames.push(HintToTypeFrame::Enter {
                                    src: HintSource::Alias,
                                    hint: *rhs,
                                });
                            }
                            TypeDefEntry::Enum { enum_id, .. } => {
                                let enum_id = *enum_id;
                                frames.push(HintToTypeFrame::FinishClosedAlias(alias_name_id));
                                frames.push(HintToTypeFrame::FinishEnum {
                                    enum_id,
                                    name: alias_name_id,
                                });
                                for &(_, payload, _) in alias_ir.enum_variants(enum_id).iter().rev()
                                {
                                    if let Some(p_hint) = payload {
                                        frames.push(HintToTypeFrame::Enter {
                                            src: HintSource::Alias,
                                            hint: p_hint,
                                        });
                                    }
                                }
                            }
                            TypeDefEntry::Opaque { .. } | TypeDefEntry::ScriptOpaque { .. } => {
                                let opaque_name = arena.intern_name(name_str);
                                let ty = arena.intern_opaque(opaque_name);
                                closed_memo.insert(alias_name_id, ty);
                                vals.push(ty);
                            }
                        }
                    }
                    HintNode::Option(inner) | HintNode::List(inner) | HintNode::Set(inner) => {
                        frames.push(HintToTypeFrame::Exit { src, hint });
                        frames.push(HintToTypeFrame::Enter { src, hint: inner });
                    }
                    HintNode::Pipe(inner) => {
                        frames.push(HintToTypeFrame::Exit { src, hint });
                        frames.push(HintToTypeFrame::Enter { src, hint: inner });
                    }
                    HintNode::Map(k, v) | HintNode::Result(k, v) => {
                        frames.push(HintToTypeFrame::Exit { src, hint });
                        frames.push(HintToTypeFrame::Enter { src, hint: v });
                        frames.push(HintToTypeFrame::Enter { src, hint: k });
                    }
                    HintNode::Tuple { start, len } => {
                        frames.push(HintToTypeFrame::Exit { src, hint });
                        for &e in ir.hint_slice(start, len).iter().rev() {
                            frames.push(HintToTypeFrame::Enter { src, hint: e });
                        }
                    }
                    HintNode::Record { start, len } | HintNode::OpenRecord { start, len } => {
                        frames.push(HintToTypeFrame::Exit { src, hint });
                        for &(_, v) in ir.hint_field_slice(start, len).iter().rev() {
                            frames.push(HintToTypeFrame::Enter { src, hint: v });
                        }
                    }
                    HintNode::Fn {
                        args_start,
                        args_len,
                        ret,
                        eff,
                    } => {
                        frames.push(HintToTypeFrame::Exit { src, hint });
                        let eff_node = ir.sig_effect(eff);
                        for &ft in ir
                            .hint_slice(eff_node.fails_start, eff_node.fails_len)
                            .iter()
                            .rev()
                        {
                            frames.push(HintToTypeFrame::Enter { src, hint: ft });
                        }
                        frames.push(HintToTypeFrame::Enter { src, hint: ret });
                        for &a in ir.hint_slice(args_start, args_len).iter().rev() {
                            frames.push(HintToTypeFrame::Enter { src, hint: a });
                        }
                    }
                }
            }
            HintToTypeFrame::FinishClosedAlias(alias_name_id) => {
                let ty = *vals.last().expect("closed alias type");
                closed_memo.insert(alias_name_id, ty);
            }
            HintToTypeFrame::FinishEnum { enum_id, name } => {
                let variants = alias_ir.enum_variants(enum_id);
                let payload_count = variants.iter().filter(|(_, p, _)| p.is_some()).count();
                let start = vals.len() - payload_count;
                let payload_tys: Vec<TypeId> = vals.drain(start..).collect();
                let mut pi = 0usize;
                let mut arena_variants = Vec::with_capacity(variants.len());
                for &(tag, payload, _) in variants {
                    let tag_id = arena.intern_arc_name(alias_ir.str_arc(tag));
                    if payload.is_some() {
                        arena_variants.push((tag_id, payload_tys[pi].0));
                        pi += 1;
                    } else {
                        arena_variants.push((tag_id, NO_PAYLOAD));
                    }
                }
                heapsort_by(&mut arena_variants, |a, b| {
                    arena.name(a.0).cmp(arena.name(b.0))
                });
                let enum_name_id = arena.intern_arc_name(alias_ir.str_arc(name));
                let ty = arena.intern_enum_sorted(enum_name_id, &arena_variants);
                vals.push(ty);
            }
            HintToTypeFrame::Exit { src, hint } => {
                let ir = match src {
                    HintSource::Local => hint_ir,
                    HintSource::Alias => alias_ir,
                };
                match ir.hint(hint) {
                    HintNode::Option(_) => {
                        let inner = vals.pop().expect("option inner");
                        vals.push(arena.intern_option(inner));
                    }
                    HintNode::Result(_, _) => {
                        let err = vals.pop().expect("result err");
                        let ok = vals.pop().expect("result ok");
                        vals.push(arena.intern_result(ok, err));
                    }
                    HintNode::List(_) => {
                        let inner = vals.pop().expect("list inner");
                        vals.push(arena.intern_list(inner));
                    }
                    HintNode::Set(_) => {
                        let k = vals.pop().expect("set inner");
                        vals.push(arena.intern_set(k));
                    }
                    HintNode::Map(_, _) => {
                        let v = vals.pop().expect("map v");
                        let k = vals.pop().expect("map k");
                        vals.push(arena.intern_map(k, v));
                    }
                    HintNode::Tuple { len, .. } => {
                        let n = len as usize;
                        let start = vals.len() - n;
                        let elems: Vec<TypeId> = vals.drain(start..).collect();
                        vals.push(arena.intern_tuple(&elems));
                    }
                    HintNode::Record { start, len } => {
                        let n = len as usize;
                        let drain_start = vals.len() - n;
                        let field_tys: Vec<TypeId> = vals.drain(drain_start..).collect();
                        let field_defs = ir.hint_field_slice(start, len);
                        let mut fields = Vec::with_capacity(n);
                        for (&(k, _), ty) in field_defs.iter().zip(field_tys) {
                            let name_id = arena.intern_arc_name(ir.str_arc(k));
                            fields.push((name_id, ty));
                        }
                        vals.push(arena.intern_record(&fields, None));
                    }
                    HintNode::OpenRecord { start, len } => {
                        let n = len as usize;
                        let drain_start = vals.len() - n;
                        let field_tys: Vec<TypeId> = vals.drain(drain_start..).collect();
                        let field_defs = ir.hint_field_slice(start, len);
                        let mut fields = Vec::with_capacity(n);
                        for (&(k, _), ty) in field_defs.iter().zip(field_tys) {
                            let name_id = arena.intern_arc_name(ir.str_arc(k));
                            fields.push((name_id, ty));
                        }
                        let row = fresh_var();
                        vals.push(arena.intern_record(&fields, Some(row)));
                    }
                    HintNode::Pipe(_) => {
                        let inner = vals.pop().expect("pipe inner");
                        vals.push(arena.intern_pipe(inner, crate::types::EffectRowId::PURE));
                    }
                    HintNode::Fn { args_len, eff, .. } => {
                        let eff_node = ir.sig_effect(eff);
                        let fail_start = vals.len() - eff_node.fails_len as usize;
                        let fail_tys: Vec<TypeId> = vals.drain(fail_start..).collect();
                        let ret = vals.pop().expect("fn ret");
                        let arg_start = vals.len() - args_len as usize;
                        let args: Vec<TypeId> = vals.drain(arg_start..).collect();
                        let io_caps: BTreeSet<String> = ir
                            .sig_io_cap_slice(eff_node.io_caps_start, eff_node.io_caps_len)
                            .iter()
                            .map(|&(cap, _)| ir.str(cap).to_string())
                            .collect();
                        let row = crate::types::ArenaEffectRow {
                            io_untagged: eff_node.io_untagged,
                            io_opaque_caps: io_caps.clone(),
                            io_caps,
                            io_origin: None,
                            io_cap_origins: BTreeMap::new(),
                            io_cap_ops: BTreeMap::new(),
                            fails: fail_tys
                                .into_iter()
                                .map(|ty| crate::types::ArenaFailEffect { ty, origin: None })
                                .collect(),
                            tail: None,
                            tail_origin: None,
                        };
                        let eff_id = arena.intern_effect_row(row);
                        vals.push(arena.intern_fn(&args, ret, eff_id));
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    check_arena_budget(arena, 0, root_pos, budget)?;
    Ok(vals.pop().expect("resolved hint type"))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_enum_into_arena(
    ir: &IrArena,
    alias_ir: &IrArena,
    resolved: &ResolvedTypes,
    enum_id: EnumId,
    arena: &mut TypeArena,
    closed_memo: &mut BTreeMap<StrId, TypeId>,
    fresh_var: &mut impl FnMut() -> u32,
    budget: &mut crate::budget::CompileBudgetGuard<'_>,
) -> Result<TypeId, Diagnostic> {
    let def = ir.enum_def(enum_id);
    let variants = ir.enum_variants(enum_id);
    let mut arena_variants = Vec::with_capacity(variants.len());
    for &(tag, payload, _) in variants {
        let tag_id = arena.intern_arc_name(ir.str_arc(tag));
        if let Some(p_hint) = payload {
            let p_ty = resolve_hint_into_arena(
                ir,
                alias_ir,
                resolved,
                p_hint,
                arena,
                closed_memo,
                fresh_var,
                budget,
            )?;
            arena_variants.push((tag_id, p_ty.0));
        } else {
            arena_variants.push((tag_id, NO_PAYLOAD));
        }
    }
    heapsort_by(&mut arena_variants, |a, b| {
        arena.name(a.0).cmp(arena.name(b.0))
    });
    let enum_name_id = arena.intern_arc_name(ir.str_arc(def.name));
    let ty = arena.intern_enum_sorted(enum_name_id, &arena_variants);
    check_arena_budget(arena, 0, Pos::default(), budget)?;
    Ok(ty)
}

pub(crate) fn format_hint_ir(hint_ir: &IrArena, alias_ir: &IrArena, root: HintId) -> String {
    enum Task {
        Hint(HintSource, HintId),
        Lit(&'static str),
        Sym(HintSource, StrId),
        FieldKey(HintSource, StrId),
    }
    let max_chars = crate::types::DIAGNOSTIC_TYPE_MAX_CHARS;
    let mut out = String::new();
    let mut tasks = vec![Task::Hint(HintSource::Local, root)];
    while let Some(task) = tasks.pop() {
        if out.len() >= max_chars {
            out.push_str("...");
            return out;
        }
        match task {
            Task::Lit(s) => out.push_str(s),
            Task::Sym(src, s) => {
                let ir = match src {
                    HintSource::Local => hint_ir,
                    HintSource::Alias => alias_ir,
                };
                out.push_str(ir.str(s));
            }
            Task::FieldKey(src, k) => {
                let ir = match src {
                    HintSource::Local => hint_ir,
                    HintSource::Alias => alias_ir,
                };
                out.push(':');
                out.push_str(ir.str(k));
                out.push(' ');
            }
            Task::Hint(src, hint) => {
                let ir = match src {
                    HintSource::Local => hint_ir,
                    HintSource::Alias => alias_ir,
                };
                match ir.hint(hint) {
                    HintNode::Int => out.push_str("int"),
                    HintNode::Float => out.push_str("float"),
                    HintNode::Text => out.push_str("text"),
                    HintNode::Bool => out.push_str("bool"),
                    HintNode::Char => out.push_str("char"),
                    HintNode::Unit => out.push_str("unit"),
                    HintNode::Bytes => out.push_str("bytes"),
                    HintNode::Dyn => out.push_str("dyn"),
                    HintNode::Var(name_id) => out.push_str(ir.str(name_id)),
                    HintNode::Alias(name_id) => {
                        let name_str = ir.str(name_id);
                        if let Some(alias_name_id) = alias_ir.lookup_str(name_str) {
                            match alias_ir.type_defs.get(&alias_name_id) {
                                Some(TypeDefEntry::Alias { rhs, .. }) => {
                                    tasks.push(Task::Hint(HintSource::Alias, *rhs));
                                }
                                Some(
                                    TypeDefEntry::Enum { .. }
                                    | TypeDefEntry::Opaque { .. }
                                    | TypeDefEntry::ScriptOpaque { .. },
                                )
                                | None => out.push_str(name_str),
                            }
                        } else {
                            out.push_str(name_str);
                        }
                    }
                    HintNode::Option(inner) => {
                        out.push_str("(option ");
                        tasks.push(Task::Lit(")"));
                        tasks.push(Task::Hint(src, inner));
                    }
                    HintNode::Result(ok, err) => {
                        out.push_str("(result ");
                        tasks.push(Task::Lit(")"));
                        tasks.push(Task::Hint(src, err));
                        tasks.push(Task::Lit(" "));
                        tasks.push(Task::Hint(src, ok));
                    }
                    HintNode::List(inner) => {
                        out.push_str("(list ");
                        tasks.push(Task::Lit(")"));
                        tasks.push(Task::Hint(src, inner));
                    }
                    HintNode::Set(inner) => {
                        out.push_str("(set ");
                        tasks.push(Task::Lit(")"));
                        tasks.push(Task::Hint(src, inner));
                    }
                    HintNode::Pipe(inner) => {
                        out.push_str("(pipe ");
                        tasks.push(Task::Lit(")"));
                        tasks.push(Task::Hint(src, inner));
                    }
                    HintNode::Map(k, v) => {
                        out.push_str("(map ");
                        tasks.push(Task::Lit(")"));
                        tasks.push(Task::Hint(src, v));
                        tasks.push(Task::Lit(" "));
                        tasks.push(Task::Hint(src, k));
                    }
                    HintNode::Tuple { start, len } => {
                        out.push('[');
                        tasks.push(Task::Lit("]"));
                        let elems = ir.hint_slice(start, len);
                        for (i, &e) in elems.iter().enumerate().rev() {
                            tasks.push(Task::Hint(src, e));
                            if i > 0 {
                                tasks.push(Task::Lit(" "));
                            }
                        }
                    }
                    HintNode::Record { start, len } => {
                        out.push('{');
                        tasks.push(Task::Lit("}"));
                        let fields = ir.hint_field_slice(start, len);
                        for (i, &(k, v)) in fields.iter().enumerate().rev() {
                            tasks.push(Task::Hint(src, v));
                            tasks.push(Task::FieldKey(src, k));
                            if i > 0 {
                                tasks.push(Task::Lit(" "));
                            }
                        }
                    }
                    HintNode::OpenRecord { start, len } => {
                        out.push_str("(open {");
                        tasks.push(Task::Lit("})"));
                        let fields = ir.hint_field_slice(start, len);
                        for (i, &(k, v)) in fields.iter().enumerate().rev() {
                            tasks.push(Task::Hint(src, v));
                            tasks.push(Task::FieldKey(src, k));
                            if i > 0 {
                                tasks.push(Task::Lit(" "));
                            }
                        }
                    }
                    HintNode::Fn {
                        args_start,
                        args_len,
                        ret,
                        eff,
                    } => {
                        out.push_str("(fn [");
                        tasks.push(Task::Lit(")"));
                        let eff_node = ir.sig_effect(eff);
                        let has_eff = eff_node.io_untagged
                            || eff_node.io_caps_len > 0
                            || eff_node.fails_len > 0
                            || eff_node.tail.is_some();
                        if has_eff {
                            if !eff_node.io_untagged
                                && eff_node.io_caps_len == 0
                                && eff_node.fails_len == 0
                            {
                                if let Some(tail) = eff_node.tail {
                                    tasks.push(Task::Sym(src, tail));
                                    tasks.push(Task::Lit(" ! "));
                                }
                            } else {
                                tasks.push(Task::Lit("}"));
                                let mut need_sep = false;
                                if let Some(tail) = eff_node.tail {
                                    tasks.push(Task::Sym(src, tail));
                                    tasks.push(Task::Lit("| "));
                                    need_sep = true;
                                }
                                let fails = ir.hint_slice(eff_node.fails_start, eff_node.fails_len);
                                for (i, &ft) in fails.iter().enumerate().rev() {
                                    if need_sep || i + 1 < fails.len() {
                                        tasks.push(Task::Lit(" "));
                                    }
                                    tasks.push(Task::Lit(")"));
                                    tasks.push(Task::Hint(src, ft));
                                    tasks.push(Task::Lit("(fail "));
                                    need_sep = true;
                                }
                                let caps = ir
                                    .sig_io_cap_slice(eff_node.io_caps_start, eff_node.io_caps_len);
                                for &(cap, _) in caps.iter().rev() {
                                    if need_sep {
                                        tasks.push(Task::Lit(" "));
                                    }
                                    tasks.push(Task::Sym(src, cap));
                                    need_sep = true;
                                }
                                if eff_node.io_untagged {
                                    if need_sep {
                                        tasks.push(Task::Lit(" "));
                                    }
                                    tasks.push(Task::Lit("io"));
                                }
                                tasks.push(Task::Lit(" ! #{"));
                            }
                        }
                        tasks.push(Task::Hint(src, ret));
                        tasks.push(Task::Lit("] "));
                        let args = ir.hint_slice(args_start, args_len);
                        for (i, &a) in args.iter().enumerate().rev() {
                            tasks.push(Task::Hint(src, a));
                            if i > 0 {
                                tasks.push(Task::Lit(" "));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn hint_is_key(
    ir: &IrArena,
    hint_id: HintId,
    alias_ir: &IrArena,
    resolved: &ResolvedTypes,
) -> bool {
    match ir.hint(hint_id) {
        HintNode::Int | HintNode::Bool | HintNode::Text | HintNode::Bytes => true,
        HintNode::Alias(name) => alias_ir
            .lookup_str(ir.str(name))
            .is_some_and(|aid| resolved.alias_is_key_type(aid)),
        _ => false,
    }
}

#[allow(dead_code)]
pub(crate) fn _assert_type_node_copy(_: TypeNode) {}
