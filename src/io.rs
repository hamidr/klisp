use crate::ast::Pos;
use crate::budget::Limits;
use crate::eval::{CallFrame, Machine, PendingIo, Program, Stop, VmStep};
use crate::journal::JournalError;
use crate::signature::{is_boundary_value, BoundaryType, KeyType};
use crate::traverse::{DropDrain, Event, Traversal};
use crate::types::Infer;
use crate::value::Value;
use crate::value::{Callable, Func, PipeHead, PipeNode, PipeTerminal, PipeVal, StageArg};
use crate::CallError;
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::sync::Arc;

mod render;

/// Default cap on the number of IO commands a single chain may issue.
pub const DEFAULT_MAX_STEPS: usize = 16;

/// Types permitted across the host IO command boundary.
#[non_exhaustive]
pub enum CommandType {
    Scalar(BoundaryType),
    Option(BoundaryType),
    Result(Box<CommandType>, Box<CommandType>),
    List(Box<CommandType>),
    Map(KeyType, Box<CommandType>),
    Tuple(Vec<CommandType>),
    /// Closed structural record with named fields and typed values.
    Record(BTreeMap<String, CommandType>),
    /// Open structural record with required fields and boundary-valid extra fields (parameter position only).
    ///
    /// Validated at compile/declare time for both IO commands and pipe sources:
    /// rejected anywhere in return position, and `BoundaryType::OpenRecord` is
    /// rejected inside `CommandType::Scalar` or `CommandType::Option`. At each
    /// call site, passed records must have concrete boundary-valid field types
    /// (including empty `{}` when no fields are required; no closures, pipes,
    /// IO handles, or unresolved polymorphic values).
    OpenRecord(BTreeMap<String, CommandType>),
    /// Any serializable runtime value (parameter position only).
    ///
    /// Accepts every boundary value plus `char` (and containers of `char`) and
    /// unresolved polymorphic empty values (`nil`, `[]`, `(hmap)`, `#{}`). Rejects
    /// function values, `io` handles, and `pipe` handles, and is rejected
    /// anywhere in return position.
    /// Host-registered nominal bytes-backed opaque type.
    Opaque(String),
    Any,
}

impl CommandType {
    /// Builds a host-registered nominal opaque command type.
    pub fn opaque(name: impl Into<String>) -> Self {
        CommandType::Opaque(name.into())
    }

    /// Builds the `unit` command type (`CommandType::Scalar(BoundaryType::Unit)`).
    ///
    /// Use this as the return type of fire-and-forget host commands so
    /// functions can return `unit` without dummy values.
    pub fn unit() -> Self {
        CommandType::Scalar(BoundaryType::Unit)
    }

    /// Builds a nominal tagged union command type (`CommandType::Scalar(BoundaryType::Enum { .. })`).
    ///
    /// Use this in [`CommandSig`] parameters or return types (and `pipe_source`
    /// signatures) to pass or receive `defdata` enum values across the host IO
    /// boundary with full `Journal` and `IoCache` serialization support.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{
    ///     declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
    ///     StepResult, Value, DEFAULT_FUEL,
    /// };
    /// use std::collections::BTreeMap;
    ///
    /// let outcome_ty = CommandType::enum_type(
    ///     "Outcome",
    ///     BTreeMap::from([
    ///         ("Ok".to_string(), None),
    ///         ("Err".to_string(), Some(BoundaryType::Text)),
    ///     ]),
    /// );
    /// let dialect = Dialect::new().command(CommandSig::new(
    ///     "submit",
    ///     vec![CommandType::Scalar(BoundaryType::Text)],
    ///     outcome_ty,
    /// ));
    ///
    /// let f = declare_with(&dialect, "run", r#"(fn [msg] (submit msg))"#).unwrap();
    /// assert_eq!(f.signature().to_string(), "(text) -> Outcome ! {io}");
    ///
    /// let args = [Value::text("hello")];
    /// let mut journal = Journal::new();
    /// let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    ///
    /// let step0 = f.step(&args, &journal, &limits);
    /// let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    ///     panic!("expected submit command");
    /// };
    /// journal.push(command.name, command.args, Value::variant("Outcome", "Ok", None));
    ///
    /// let restored = Journal::from_text(&journal.to_text()).unwrap();
    /// let step1 = f.step(&args, &restored, &limits);
    /// assert_eq!(
    ///     step1.result.unwrap(),
    ///     StepResult::Done(Value::variant("Outcome", "Ok", None))
    /// );
    /// ```
    pub fn enum_type(
        name: impl Into<String>,
        variants: BTreeMap<String, Option<BoundaryType>>,
    ) -> Self {
        CommandType::Scalar(BoundaryType::enum_type(name, variants))
    }

    pub fn list(elem: CommandType) -> Self {
        CommandType::List(Box::new(elem))
    }

    pub fn result(ok: CommandType, err: CommandType) -> Self {
        CommandType::Result(Box::new(ok), Box::new(err))
    }

    pub fn map(key: KeyType, val: CommandType) -> Self {
        CommandType::Map(key, Box::new(val))
    }

    pub fn tuple(items: Vec<CommandType>) -> Self {
        CommandType::Tuple(items)
    }

    /// Builds a closed structural record command type from field names and types.
    pub fn record(fields: BTreeMap<String, CommandType>) -> Self {
        CommandType::Record(fields)
    }

    /// Builds an open structural record command type from required field names and types.
    pub fn open_record(fields: BTreeMap<String, CommandType>) -> Self {
        CommandType::OpenRecord(fields)
    }

    /// Builds an open structural record command type accepting any boundary-valid record.
    ///
    /// # Example
    ///
    /// ```
    /// use klisp::{
    ///     declare_with, BoundaryType, ChainLimits, CommandSig, CommandType, Dialect, Journal,
    ///     StepResult, Value, DEFAULT_FUEL,
    /// };
    /// use std::collections::BTreeMap;
    /// use std::sync::Arc;
    ///
    /// let dialect = Dialect::new().command(CommandSig::new(
    ///     "audit/write",
    ///     vec![
    ///         CommandType::Scalar(BoundaryType::Text),
    ///         CommandType::any_record(),
    ///     ],
    ///     CommandType::unit(),
    /// ));
    ///
    /// let f = declare_with(
    ///     &dialect,
    ///     "record_event",
    ///     r#"(fn [ev]
    ///          (audit/write "signup" {:email (str "" (:email ev)) :ok true}))"#,
    /// )
    /// .unwrap();
    /// assert_eq!(f.signature().to_string(), "({:email text, ...}) -> unit ! {io}");
    ///
    /// let args = [Value::record(BTreeMap::from([
    ///     (Arc::from("email"), Value::text("ada@example.test")),
    ///     (Arc::from("id"), Value::Int(7)),
    /// ]))];
    /// let mut journal = Journal::new();
    /// let limits = ChainLimits::unbounded(DEFAULT_FUEL);
    ///
    /// let step0 = f.step(&args, &journal, &limits);
    /// let StepResult::Command { index: 0, command } = step0.result.unwrap() else {
    ///     panic!("expected audit/write command");
    /// };
    /// journal.push(command.name, command.args, Value::Unit);
    ///
    /// let restored = Journal::from_text(&journal.to_text()).unwrap();
    /// let step1 = f.step(&args, &restored, &limits);
    /// assert_eq!(step1.result.unwrap(), StepResult::Done(Value::Unit));
    /// ```
    pub fn any_record() -> Self {
        CommandType::OpenRecord(BTreeMap::new())
    }

    #[inline]
    fn has_children(&self) -> bool {
        match self {
            CommandType::Result(_, _) | CommandType::List(_) | CommandType::Map(_, _) => true,
            CommandType::Tuple(items) => !items.is_empty(),
            CommandType::Record(fields) | CommandType::OpenRecord(fields) => !fields.is_empty(),
            CommandType::Scalar(_)
            | CommandType::Option(_)
            | CommandType::Opaque(_)
            | CommandType::Any => false,
        }
    }

    #[cold]
    #[inline(never)]
    fn release_orphans(&mut self) {
        if let Some(orphans) = self.take_orphans() {
            orphans.release();
        }
    }

    fn take_orphans(&mut self) -> Option<CommandOrphans> {
        match self {
            CommandType::List(inner) | CommandType::Map(_, inner) => {
                let child = std::mem::replace(inner.as_mut(), CommandType::Any);
                child.has_children().then_some(CommandOrphans::Node(child))
            }
            CommandType::Result(ok, err) => {
                let ok_child = std::mem::replace(ok.as_mut(), CommandType::Any);
                let err_child = std::mem::replace(err.as_mut(), CommandType::Any);
                match (ok_child.has_children(), err_child.has_children()) {
                    (true, true) => Some(CommandOrphans::Items(vec![ok_child, err_child])),
                    (true, false) => Some(CommandOrphans::Node(ok_child)),
                    (false, true) => Some(CommandOrphans::Node(err_child)),
                    (false, false) => None,
                }
            }
            CommandType::Tuple(items) if !items.is_empty() => {
                Some(CommandOrphans::Items(std::mem::take(items)))
            }
            CommandType::Record(fields) | CommandType::OpenRecord(fields) if !fields.is_empty() => {
                Some(CommandOrphans::Fields(std::mem::take(fields)))
            }
            _ => None,
        }
    }

    pub(crate) fn validate_opaque_types(
        &self,
        lookup: &impl Fn(&str) -> Option<bool>,
    ) -> Result<(), String> {
        let mut walk: Traversal<&CommandType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                CommandType::Scalar(b) | CommandType::Option(b) => {
                    b.validate_opaque_types(lookup)?;
                }
                CommandType::Opaque(name) => {
                    if lookup(name).is_none() {
                        return Err(format!("references unregistered opaque type `{name}`"));
                    }
                }
                CommandType::Map(k, inner) => {
                    k.validate_opaque_types(lookup, "map key")?;
                    walk.enter(inner);
                }
                CommandType::List(inner) => walk.enter(inner),
                CommandType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                CommandType::Tuple(items) => walk.enter_all(items.iter()),
                CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                    walk.enter_all(fields.values());
                }
                CommandType::Any => {}
            }
        }
        Ok(())
    }

    #[inline]
    pub(crate) fn contains_pipe(&self) -> bool {
        match self {
            CommandType::Scalar(b) | CommandType::Option(b) => b.contains_pipe(),
            CommandType::Opaque(_) | CommandType::Any => false,
            _ => self.contains_pipe_compound(),
        }
    }

    #[inline(never)]
    fn contains_pipe_compound(&self) -> bool {
        let mut walk: Traversal<&CommandType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                CommandType::Scalar(b) | CommandType::Option(b) => {
                    if b.contains_pipe() {
                        return true;
                    }
                }
                CommandType::List(inner) | CommandType::Map(_, inner) => walk.enter(inner),
                CommandType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                CommandType::Tuple(items) => walk.enter_all(items.iter()),
                CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                    walk.enter_all(fields.values());
                }
                CommandType::Opaque(_) | CommandType::Any => {}
            }
        }
        false
    }

    #[inline]
    pub(crate) fn contains_boundary_open_record(&self) -> bool {
        match self {
            CommandType::Scalar(b) | CommandType::Option(b) => b.contains_open_record(),
            CommandType::Opaque(_) | CommandType::Any => false,
            _ => self.contains_boundary_open_record_compound(),
        }
    }

    #[inline(never)]
    fn contains_boundary_open_record_compound(&self) -> bool {
        let mut walk: Traversal<&CommandType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                CommandType::Scalar(b) | CommandType::Option(b) => {
                    if b.contains_open_record() {
                        return true;
                    }
                }
                CommandType::List(inner) | CommandType::Map(_, inner) => walk.enter(inner),
                CommandType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                CommandType::Tuple(items) => walk.enter_all(items.iter()),
                CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                    walk.enter_all(fields.values());
                }
                CommandType::Opaque(_) | CommandType::Any => {}
            }
        }
        false
    }

    #[inline]
    pub(crate) fn contains_command_open_record(&self) -> bool {
        match self {
            CommandType::Scalar(_)
            | CommandType::Option(_)
            | CommandType::Opaque(_)
            | CommandType::Any => false,
            CommandType::OpenRecord(_) => true,
            _ => self.contains_command_open_record_compound(),
        }
    }

    #[inline(never)]
    fn contains_command_open_record_compound(&self) -> bool {
        let mut walk: Traversal<&CommandType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                CommandType::Scalar(_)
                | CommandType::Option(_)
                | CommandType::Opaque(_)
                | CommandType::Any => {}
                CommandType::List(inner) | CommandType::Map(_, inner) => walk.enter(inner),
                CommandType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                CommandType::Tuple(items) => walk.enter_all(items.iter()),
                CommandType::Record(fields) => walk.enter_all(fields.values()),
                CommandType::OpenRecord(_) => return true,
            }
        }
        false
    }

    #[inline]
    pub(crate) fn contains_command_any(&self) -> bool {
        match self {
            CommandType::Scalar(_) | CommandType::Option(_) | CommandType::Opaque(_) => false,
            CommandType::Any => true,
            _ => self.contains_command_any_compound(),
        }
    }

    #[inline(never)]
    fn contains_command_any_compound(&self) -> bool {
        let mut walk: Traversal<&CommandType, Infallible> = Traversal::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            let cur = match event {
                Event::Enter(ty) => ty,
                Event::Exit(never) => match never {},
            };
            match cur {
                CommandType::Scalar(_) | CommandType::Option(_) | CommandType::Opaque(_) => {}
                CommandType::List(inner) | CommandType::Map(_, inner) => walk.enter(inner),
                CommandType::Result(ok, err) => walk.enter_all([ok.as_ref(), err.as_ref()]),
                CommandType::Tuple(items) => walk.enter_all(items.iter()),
                CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                    walk.enter_all(fields.values());
                }
                CommandType::Any => return true,
            }
        }
        false
    }

    #[inline]
    pub(crate) fn to_param_type_id(
        &self,
        infer: &mut Infer,
        open_records: &mut Vec<crate::types::TypeId>,
        any_values: &mut Vec<crate::types::TypeId>,
    ) -> crate::types::TypeId {
        match self {
            CommandType::Scalar(b) => b.to_type_id(&mut infer.arena),
            CommandType::Option(b) => {
                let inner = b.to_type_id(&mut infer.arena);
                infer.arena.intern_option(inner)
            }
            CommandType::Opaque(name) => {
                let name_id = infer.arena.intern_name(name.as_str());
                infer.arena.intern_opaque(name_id)
            }
            CommandType::Any => {
                let ty = infer.fresh_id();
                any_values.push(ty);
                ty
            }
            _ => self.to_param_type_id_compound(infer, open_records, any_values),
        }
    }

    #[inline(never)]
    fn to_param_type_id_compound(
        &self,
        infer: &mut Infer,
        open_records: &mut Vec<crate::types::TypeId>,
        any_values: &mut Vec<crate::types::TypeId>,
    ) -> crate::types::TypeId {
        use crate::types::{NameId, TypeId};
        enum Exit {
            Result,
            List,
            Map(KeyType),
            Tuple(usize),
            Record(Vec<NameId>),
            OpenRecord(Vec<NameId>),
        }

        let mut walk: Traversal<&CommandType, Exit> = Traversal::new();
        let mut built: Vec<TypeId> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    CommandType::Scalar(b) => built.push(b.to_type_id(&mut infer.arena)),
                    CommandType::Option(b) => {
                        let inner = b.to_type_id(&mut infer.arena);
                        built.push(infer.arena.intern_option(inner));
                    }
                    CommandType::Opaque(name) => {
                        let name_id = infer.arena.intern_name(name.as_str());
                        built.push(infer.arena.intern_opaque(name_id));
                    }
                    CommandType::List(e) => {
                        walk.exit(Exit::List);
                        walk.enter(e);
                    }
                    CommandType::Result(ok, err) => {
                        walk.exit(Exit::Result);
                        walk.enter_all([ok.as_ref(), err.as_ref()]);
                    }
                    CommandType::Map(k, v) => {
                        walk.exit(Exit::Map(k.clone()));
                        walk.enter(v);
                    }
                    CommandType::Tuple(ts) => {
                        walk.exit(Exit::Tuple(ts.len()));
                        walk.enter_all(ts.iter());
                    }
                    CommandType::Record(fields) => {
                        let keys: Vec<NameId> = fields
                            .keys()
                            .map(|k| infer.arena.intern_name(k.as_str()))
                            .collect();
                        walk.exit(Exit::Record(keys));
                        walk.enter_all(fields.values());
                    }
                    CommandType::OpenRecord(fields) => {
                        let keys: Vec<NameId> = fields
                            .keys()
                            .map(|k| infer.arena.intern_name(k.as_str()))
                            .collect();
                        walk.exit(Exit::OpenRecord(keys));
                        walk.enter_all(fields.values());
                    }
                    CommandType::Any => {
                        let ty = infer.fresh_id();
                        any_values.push(ty);
                        built.push(ty);
                    }
                },
                Event::Exit(exit) => {
                    let ty = match exit {
                        Exit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            infer.arena.intern_result(ok, err)
                        }
                        Exit::List => {
                            let e = built.pop().expect("list elem");
                            infer.arena.intern_list(e)
                        }
                        Exit::Map(k) => {
                            let v = built.pop().expect("map val");
                            let k_id = k.to_type_id(&mut infer.arena);
                            infer.arena.intern_map(k_id, v)
                        }
                        Exit::Tuple(len) => {
                            let start = built.len() - len;
                            let elems: Vec<TypeId> = built.drain(start..).collect();
                            infer.arena.intern_tuple(&elems)
                        }
                        Exit::Record(keys) => {
                            let start = built.len() - keys.len();
                            let fields: Vec<(NameId, TypeId)> =
                                keys.into_iter().zip(built.drain(start..)).collect();
                            infer.arena.intern_record_sorted(&fields, None)
                        }
                        Exit::OpenRecord(keys) => {
                            let start = built.len() - keys.len();
                            let req: Vec<(NameId, TypeId)> =
                                keys.into_iter().zip(built.drain(start..)).collect();
                            let row = infer.fresh_var();
                            let ty = infer.arena.intern_record_sorted(&req, Some(row));
                            open_records.push(ty);
                            ty
                        }
                    };
                    built.push(ty);
                }
            }
        }
        built.pop().expect("root param type")
    }

    #[inline]
    pub(crate) fn to_type_id(&self, arena: &mut crate::types::TypeArena) -> crate::types::TypeId {
        match self {
            CommandType::Scalar(b) => b.to_type_id(arena),
            CommandType::Option(b) => {
                let inner = b.to_type_id(arena);
                arena.intern_option(inner)
            }
            CommandType::Opaque(name) => {
                let name_id = arena.intern_name(name.as_str());
                arena.intern_opaque(name_id)
            }
            CommandType::Any => crate::types::TypeId::UNIT,
            _ => self.to_type_id_compound(arena),
        }
    }

    #[inline(never)]
    fn to_type_id_compound(&self, arena: &mut crate::types::TypeArena) -> crate::types::TypeId {
        use crate::types::{NameId, TypeId};
        enum Exit {
            Result,
            List,
            Map(KeyType),
            Tuple(usize),
            Record(Vec<NameId>),
        }

        let mut walk: Traversal<&CommandType, Exit> = Traversal::new();
        let mut built: Vec<TypeId> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(cur) => match cur {
                    CommandType::Scalar(b) => built.push(b.to_type_id(arena)),
                    CommandType::Option(b) => {
                        let inner = b.to_type_id(arena);
                        built.push(arena.intern_option(inner));
                    }
                    CommandType::Opaque(name) => {
                        let name_id = arena.intern_name(name.as_str());
                        built.push(arena.intern_opaque(name_id));
                    }
                    CommandType::List(e) => {
                        walk.exit(Exit::List);
                        walk.enter(e);
                    }
                    CommandType::Result(ok, err) => {
                        walk.exit(Exit::Result);
                        walk.enter_all([ok.as_ref(), err.as_ref()]);
                    }
                    CommandType::Map(k, v) => {
                        walk.exit(Exit::Map(k.clone()));
                        walk.enter(v);
                    }
                    CommandType::Tuple(ts) => {
                        walk.exit(Exit::Tuple(ts.len()));
                        walk.enter_all(ts.iter());
                    }
                    CommandType::Record(fields) | CommandType::OpenRecord(fields) => {
                        let keys: Vec<NameId> = fields
                            .keys()
                            .map(|k| arena.intern_name(k.as_str()))
                            .collect();
                        walk.exit(Exit::Record(keys));
                        walk.enter_all(fields.values());
                    }
                    CommandType::Any => built.push(TypeId::UNIT),
                },
                Event::Exit(exit) => {
                    let ty = match exit {
                        Exit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            arena.intern_result(ok, err)
                        }
                        Exit::List => {
                            let e = built.pop().expect("list elem");
                            arena.intern_list(e)
                        }
                        Exit::Map(k) => {
                            let v = built.pop().expect("map val");
                            let k_id = k.to_type_id(arena);
                            arena.intern_map(k_id, v)
                        }
                        Exit::Tuple(len) => {
                            let start = built.len() - len;
                            let elems: Vec<TypeId> = built.drain(start..).collect();
                            arena.intern_tuple(&elems)
                        }
                        Exit::Record(keys) => {
                            let start = built.len() - keys.len();
                            let fields: Vec<(NameId, TypeId)> =
                                keys.into_iter().zip(built.drain(start..)).collect();
                            arena.intern_record_sorted(&fields, None)
                        }
                    };
                    built.push(ty);
                }
            }
        }
        built.pop().expect("root command type")
    }

    #[inline]
    pub fn matches_value(&self, v: &Value) -> bool {
        match (self, v) {
            (CommandType::Scalar(b), val) => b.matches_value(val),
            (CommandType::Option(_), Value::Option(None)) => true,
            (CommandType::Option(b), Value::Option(Some(inner))) => b.matches_value(inner),
            (CommandType::Option(_), _) => false,
            (CommandType::Opaque(name), Value::Opaque(o)) => o.tag() == name.as_str(),
            (CommandType::Opaque(_), _) => false,
            (CommandType::Any, val) => is_any_command_value(val),
            _ => self.matches_value_compound(v),
        }
    }

    #[inline(never)]
    fn matches_value_compound(&self, v: &Value) -> bool {
        let mut walk: Traversal<(&CommandType, &Value), Infallible> = Traversal::new();
        walk.enter((self, v));
        while let Some(event) = walk.next() {
            let (ty, val) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            match (ty, val) {
                (CommandType::Scalar(b), val) => {
                    if !b.matches_value(val) {
                        return false;
                    }
                }
                (CommandType::Option(_), Value::Option(None)) => {}
                (CommandType::Option(b), Value::Option(Some(inner))) => {
                    if !b.matches_value(inner) {
                        return false;
                    }
                }
                (CommandType::Opaque(name), Value::Opaque(o)) => {
                    if o.tag() != name.as_str() {
                        return false;
                    }
                }
                (CommandType::List(elem), Value::List(l)) => {
                    walk.enter_all(l.as_slice().iter().map(|item| (elem.as_ref(), item)));
                }
                (CommandType::Result(ok, _), Value::Result(Ok(v))) => {
                    walk.enter((ok, v));
                }
                (CommandType::Result(_, err), Value::Result(Err(v))) => {
                    walk.enter((err, v));
                }
                (CommandType::Map(kty, vty), Value::Map(m)) => {
                    for (k, val) in m.iter() {
                        if !kty.matches_key(k) {
                            return false;
                        }
                        walk.enter((vty, val));
                    }
                }
                (CommandType::Tuple(tys), Value::Tuple(vals)) => {
                    if tys.len() < 2 || tys.len() != vals.len() {
                        return false;
                    }
                    walk.enter_all(tys.iter().zip(vals.iter()));
                }
                (CommandType::Record(field_tys), Value::Record(rec)) => {
                    if field_tys.len() != rec.len() {
                        return false;
                    }
                    for (k, fty) in field_tys {
                        let Some(fval) = rec.get(k.as_str()) else {
                            return false;
                        };
                        walk.enter((fty, fval));
                    }
                }
                (CommandType::OpenRecord(field_tys), Value::Record(rec)) => {
                    for (k, fty) in field_tys {
                        let Some(fval) = rec.get(k.as_str()) else {
                            return false;
                        };
                        walk.enter((fty, fval));
                    }
                    for (k, fval) in rec.iter() {
                        if !field_tys.contains_key(k.as_ref()) && !is_boundary_value(fval) {
                            return false;
                        }
                    }
                }
                (CommandType::Any, val) => {
                    if !is_any_command_value(val) {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

enum CommandOrphans {
    Node(CommandType),
    Items(Vec<CommandType>),
    Fields(BTreeMap<String, CommandType>),
}

impl CommandOrphans {
    fn release(self) {
        let mut orphans = Some(self);
        let _ = DRAIN.try_with(|drain| {
            if let Some(orphans) = orphans.take() {
                drain.free(orphans);
            }
        });
        if let Some(orphans) = orphans {
            orphans.free_without_drain();
        }
    }

    fn free_without_drain(self) {
        let mut pending: Traversal<CommandOrphans, Infallible> = Traversal::new();
        let mut nodes = Vec::new();
        pending.enter(self);
        while let Some(event) = pending.next() {
            let orphans = match event {
                Event::Enter(orphans) => orphans,
                Event::Exit(never) => match never {},
            };
            match orphans {
                CommandOrphans::Node(node) => nodes.push(node),
                CommandOrphans::Items(items) => nodes.extend(items),
                CommandOrphans::Fields(fields) => nodes.extend(fields.into_values()),
            }
            for mut node in nodes.drain(..) {
                if let Some(children) = node.take_orphans() {
                    pending.enter(children);
                }
            }
        }
    }
}

thread_local! {
    static DRAIN: DropDrain<CommandOrphans> = const { DropDrain::new() };
}

impl Drop for CommandType {
    #[inline]
    fn drop(&mut self) {
        if self.has_children() {
            self.release_orphans();
        }
    }
}

enum CommandCloneExit {
    Result,
    List,
    Map(KeyType),
    Tuple(usize),
    Record(Vec<String>),
    OpenRecord(Vec<String>),
}

impl Clone for CommandType {
    #[inline]
    fn clone(&self) -> Self {
        match self {
            CommandType::Scalar(b) => CommandType::Scalar(b.clone()),
            CommandType::Option(b) => CommandType::Option(b.clone()),
            CommandType::Opaque(name) => CommandType::Opaque(name.clone()),
            CommandType::Any => CommandType::Any,
            _ => self.clone_compound(),
        }
    }
}

impl CommandType {
    #[inline(never)]
    fn clone_compound(&self) -> Self {
        let mut walk: Traversal<&CommandType, CommandCloneExit> = Traversal::new();
        let mut built: Vec<CommandType> = Vec::new();
        walk.enter(self);
        while let Some(event) = walk.next() {
            match event {
                Event::Enter(node) => match node {
                    CommandType::Scalar(b) => built.push(CommandType::Scalar(b.clone())),
                    CommandType::Option(b) => built.push(CommandType::Option(b.clone())),
                    CommandType::Opaque(name) => built.push(CommandType::Opaque(name.clone())),
                    CommandType::Any => built.push(CommandType::Any),
                    CommandType::List(inner) => {
                        walk.exit(CommandCloneExit::List);
                        walk.enter(inner);
                    }
                    CommandType::Result(ok, err) => {
                        walk.exit(CommandCloneExit::Result);
                        walk.enter_all([ok.as_ref(), err.as_ref()]);
                    }
                    CommandType::Map(k, v) => {
                        walk.exit(CommandCloneExit::Map(k.clone()));
                        walk.enter(v);
                    }
                    CommandType::Tuple(items) => {
                        walk.exit(CommandCloneExit::Tuple(items.len()));
                        walk.enter_all(items.iter());
                    }
                    CommandType::Record(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        walk.exit(CommandCloneExit::Record(keys));
                        walk.enter_all(fields.values());
                    }
                    CommandType::OpenRecord(fields) => {
                        let keys: Vec<String> = fields.keys().cloned().collect();
                        walk.exit(CommandCloneExit::OpenRecord(keys));
                        walk.enter_all(fields.values());
                    }
                },
                Event::Exit(exit) => {
                    let node = match exit {
                        CommandCloneExit::Result => {
                            let err = built.pop().expect("result err");
                            let ok = built.pop().expect("result ok");
                            CommandType::result(ok, err)
                        }
                        CommandCloneExit::List => {
                            CommandType::list(built.pop().expect("list elem"))
                        }
                        CommandCloneExit::Map(k) => {
                            CommandType::map(k, built.pop().expect("map value"))
                        }
                        CommandCloneExit::Tuple(len) => {
                            let start = built.len() - len;
                            CommandType::tuple(built.drain(start..).collect())
                        }
                        CommandCloneExit::Record(keys) => {
                            let start = built.len() - keys.len();
                            let fields = keys.into_iter().zip(built.drain(start..)).collect();
                            CommandType::record(fields)
                        }
                        CommandCloneExit::OpenRecord(keys) => {
                            let start = built.len() - keys.len();
                            let fields = keys.into_iter().zip(built.drain(start..)).collect();
                            CommandType::open_record(fields)
                        }
                    };
                    built.push(node);
                }
            }
        }
        built.pop().expect("root command type")
    }
}

impl PartialEq for CommandType {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CommandType::Scalar(x), CommandType::Scalar(y))
            | (CommandType::Option(x), CommandType::Option(y)) => x == y,
            (CommandType::Opaque(x), CommandType::Opaque(y)) => x == y,
            (CommandType::Any, CommandType::Any) => true,
            (
                CommandType::Scalar(_)
                | CommandType::Option(_)
                | CommandType::Opaque(_)
                | CommandType::Any,
                _,
            ) => false,
            _ => self.eq_compound(other),
        }
    }
}

impl CommandType {
    #[inline(never)]
    fn eq_compound(&self, other: &Self) -> bool {
        let mut walk: Traversal<(&CommandType, &CommandType), Infallible> = Traversal::new();
        walk.enter((self, other));
        while let Some(event) = walk.next() {
            let (a, b) = match event {
                Event::Enter(pair) => pair,
                Event::Exit(never) => match never {},
            };
            match (a, b) {
                (CommandType::Scalar(x), CommandType::Scalar(y))
                | (CommandType::Option(x), CommandType::Option(y)) => {
                    if x != y {
                        return false;
                    }
                }
                (CommandType::Opaque(x), CommandType::Opaque(y)) => {
                    if x != y {
                        return false;
                    }
                }
                (CommandType::Any, CommandType::Any) => {}
                (CommandType::List(x), CommandType::List(y)) => walk.enter((x, y)),
                (CommandType::Result(okx, errx), CommandType::Result(oky, erry)) => {
                    walk.enter((errx, erry));
                    walk.enter((okx, oky));
                }
                (CommandType::Map(kx, vx), CommandType::Map(ky, vy)) => {
                    if kx != ky {
                        return false;
                    }
                    walk.enter((vx, vy));
                }
                (CommandType::Tuple(xs), CommandType::Tuple(ys)) => {
                    if xs.len() != ys.len() {
                        return false;
                    }
                    walk.enter_all(xs.iter().zip(ys.iter()));
                }
                (CommandType::Record(xs), CommandType::Record(ys))
                | (CommandType::OpenRecord(xs), CommandType::OpenRecord(ys)) => {
                    if xs.len() != ys.len() {
                        return false;
                    }
                    for ((kx, vx), (ky, vy)) in xs.iter().zip(ys.iter()) {
                        if kx != ky {
                            return false;
                        }
                        walk.enter((vx, vy));
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

impl Eq for CommandType {}

#[inline]
fn is_any_command_value(v: &Value) -> bool {
    match v {
        Value::Int(_)
        | Value::Float(_)
        | Value::Bool(_)
        | Value::Text(_)
        | Value::Char(_)
        | Value::Unit
        | Value::Option(None)
        | Value::Set(_)
        | Value::Dyn(_) => true,
        Value::Func(_) | Value::Pipe(_) | Value::Lazy(_) => false,
        _ => is_any_command_value_compound(v),
    }
}

#[inline(never)]
fn is_any_command_value_compound(v: &Value) -> bool {
    let mut walk: Traversal<&Value, Infallible> = Traversal::new();
    walk.enter(v);
    while let Some(event) = walk.next() {
        let cur = match event {
            Event::Enter(val) => val,
            Event::Exit(never) => match never {},
        };
        match cur {
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Text(_)
            | Value::Bytes(_)
            | Value::Char(_)
            | Value::Unit
            | Value::Option(None)
            | Value::Set(_)
            | Value::Dyn(_) => {}
            Value::Option(Some(inner)) => walk.enter(inner),
            Value::Result(Ok(inner) | Err(inner)) => walk.enter(inner),
            Value::List(list) => walk.enter_all(list.as_slice().iter()),
            Value::Tuple(vals) => {
                if vals.len() < 2 {
                    return false;
                }
                walk.enter_all(vals.iter());
            }
            Value::Map(map) => walk.enter_all(map.values()),
            Value::Record(rec) => {
                walk.enter_all(rec.values());
            }
            Value::Variant(variant) => {
                if variant.enum_name.is_empty() || variant.tag.is_empty() {
                    return false;
                }
                if let Some(payload) = &variant.payload {
                    walk.enter(payload);
                }
            }
            Value::Opaque(o) => {
                if o.tag().is_empty() {
                    return false;
                }
            }
            Value::Func(_) | Value::Pipe(_) | Value::Lazy(_) => return false,
        }
    }
    true
}

pub(crate) fn is_valid_io_capability_name(name: &str) -> bool {
    if matches!(name, "io" | "fail" | "|") {
        return false;
    }
    crate::is_valid_opaque_type_name(name)
}

/// Typed signature of a host-registered IO command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandSig {
    pub name: String,
    pub params: Vec<CommandType>,
    pub ret: CommandType,
    /// Sorted set of host-defined IO capability labels (empty means untagged / fail-closed).
    pub io_caps: BTreeSet<String>,
}

/// Compile-time literal argument inspected by a specialized command resolver.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum LiteralArg {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    /// Argument expression is not a compile-time literal.
    Dynamic,
}

/// Per-call-site resolution context passed to a [`CommandSpecializer`].
#[derive(Clone, Debug)]
pub struct SpecializedCall<'a> {
    pub command_name: &'a str,
    pub literal_args: &'a [LiteralArg],
    pub pos: Pos,
}

/// Host callback resolving a [`CommandSig`] per call site from compile-time
/// literal arguments during typechecking.
pub type CommandSpecializer =
    dyn Fn(&SpecializedCall<'_>) -> Result<CommandSig, String> + Send + Sync;

#[derive(Clone)]
pub(crate) struct SpecializedCommand {
    pub(crate) name: String,
    pub(crate) resolver: Arc<CommandSpecializer>,
}

impl std::fmt::Debug for SpecializedCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpecializedCommand")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl CommandSig {
    pub fn new(name: impl Into<String>, params: Vec<CommandType>, ret: CommandType) -> Self {
        CommandSig {
            name: name.into(),
            params,
            ret,
            io_caps: BTreeSet::new(),
        }
    }

    /// Attaches a single host-defined IO capability label to this command signature.
    pub fn with_io_capability(mut self, cap: impl Into<String>) -> Self {
        self.io_caps.insert(cap.into());
        self
    }

    /// Attaches multiple host-defined IO capability labels to this command signature.
    pub fn with_io_capabilities(
        mut self,
        caps: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.io_caps.extend(caps.into_iter().map(Into::into));
        self
    }

    pub(crate) fn validate(&self, kind: &str) -> Result<(), String> {
        for cap in &self.io_caps {
            if !is_valid_io_capability_name(cap) {
                return Err(format!(
                    "{kind} `{}` has invalid IO capability `{cap}`",
                    self.name
                ));
            }
        }
        for (i, param) in self.params.iter().enumerate() {
            if param.contains_pipe() {
                return Err(format!(
                    "{kind} `{}` parameter {} contains BoundaryType::Pipe; pipes are not allowed in {kind} signatures",
                    self.name, i
                ));
            }
            if param.contains_boundary_open_record() {
                return Err(format!(
                    "{kind} `{}` parameter {} contains BoundaryType::OpenRecord inside Scalar/Option; use CommandType::OpenRecord instead",
                    self.name, i
                ));
            }
        }
        if self.ret.contains_pipe() {
            return Err(format!(
                "{kind} `{}` return type contains BoundaryType::Pipe; pipes are not allowed in {kind} signatures",
                self.name
            ));
        }
        if self.ret.contains_boundary_open_record() {
            return Err(format!(
                "{kind} `{}` return type contains BoundaryType::OpenRecord inside Scalar/Option; open records are only allowed in parameter position",
                self.name
            ));
        }
        if self.ret.contains_command_open_record() {
            return Err(format!(
                "{kind} `{}` return type contains CommandType::OpenRecord; open records are only allowed in parameter position",
                self.name
            ));
        }
        if self.ret.contains_command_any() {
            return Err(format!(
                "{kind} `{}` return type contains CommandType::Any; CommandType::Any is only allowed in parameter position",
                self.name
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_opaque_types(
        &self,
        kind: &str,
        lookup: impl Fn(&str) -> Option<bool>,
    ) -> Result<(), String> {
        for (i, param) in self.params.iter().enumerate() {
            if let Err(msg) = param.validate_opaque_types(&lookup) {
                return Err(format!("{kind} `{}` parameter {i} {msg}", self.name));
            }
        }
        if let Err(msg) = self.ret.validate_opaque_types(&lookup) {
            return Err(format!("{kind} `{}` return type {msg}", self.name));
        }
        Ok(())
    }
}

/// An inert IO command emitted by [`crate::CompiledFn::step`] for the host to execute.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub name: String,
    pub args: Vec<Value>,
}

/// One recorded command invocation and its host-supplied result or error.
#[derive(Clone, Debug, PartialEq)]
pub struct JournalEntry {
    pub command: String,
    pub args: Vec<Value>,
    pub result: Value,
    pub error: Option<String>,
    pub failed: Option<Value>,
}

use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_JOURNAL_LINEAGE: AtomicU64 = AtomicU64::new(1);

fn next_journal_lineage() -> u64 {
    NEXT_JOURNAL_LINEAGE.fetch_add(1, Ordering::Relaxed)
}

/// Ordered log of completed IO commands used to replay and resume a function.
#[derive(Debug)]
pub struct Journal {
    entries: Vec<JournalEntry>,
    lineage: u64,
}

impl Default for Journal {
    fn default() -> Self {
        Journal {
            entries: Vec::new(),
            lineage: next_journal_lineage(),
        }
    }
}

impl Clone for Journal {
    fn clone(&self) -> Self {
        Journal {
            entries: self.entries.clone(),
            lineage: next_journal_lineage(),
        }
    }
}

impl PartialEq for Journal {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl Journal {
    /// Creates an empty journal.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a completed command and its result to the journal.
    pub fn push(&mut self, command: impl Into<String>, args: Vec<Value>, result: Value) {
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result,
            error: None,
            failed: None,
        });
    }

    /// Appends a failed command and its error message to the journal.
    pub fn push_error(
        &mut self,
        command: impl Into<String>,
        args: Vec<Value>,
        error: impl Into<String>,
    ) {
        let msg = error.into();
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result: Value::nil(),
            failed: Some(Value::text(msg.as_str())),
            error: Some(msg),
        });
    }

    /// Appends a failed command and its typed failure [`Value`] to the journal.
    pub fn push_failed(&mut self, command: impl Into<String>, args: Vec<Value>, value: Value) {
        let error = match &value {
            Value::Text(s) => Some(s.to_string()),
            _ => None,
        };
        self.entries.push(JournalEntry {
            command: command.into(),
            args,
            result: Value::nil(),
            error,
            failed: Some(value),
        });
    }

    /// Returns all recorded entries in execution order.
    pub fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    /// Returns the number of recorded entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no entries have been recorded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn lineage(&self) -> u64 {
        self.lineage
    }

    pub(crate) fn extend_from_slice(&mut self, slice: &[JournalEntry]) {
        self.entries.extend_from_slice(slice);
    }

    /// Serializes the journal as versioned klisp data text.
    pub fn to_text(&self) -> String {
        crate::journal::to_text(self)
    }

    /// Parses a journal previously produced by [`Journal::to_text`].
    pub fn from_text(text: &str) -> Result<Self, JournalError> {
        crate::journal::from_text(text)
    }

    /// Parses a journal previously produced by [`Journal::to_text`] under custom [`crate::SourceLimits`].
    pub fn from_text_with(
        text: &str,
        limits: crate::syntax::SourceLimits,
    ) -> Result<Self, JournalError> {
        crate::journal::from_text_with(text, limits)
    }
}

/// Fuel, memory, cancellation, and step limits shared across an IO chain.
#[derive(Clone, Copy)]
pub struct ChainLimits<'a> {
    pub limits: Limits<'a>,
    pub max_steps: usize,
    pub fuel_spent: u64,
}

impl ChainLimits<'static> {
    pub fn unbounded(fuel: u64) -> Self {
        ChainLimits {
            limits: Limits::unbounded(fuel),
            max_steps: DEFAULT_MAX_STEPS,
            fuel_spent: 0,
        }
    }
}

impl<'a> ChainLimits<'a> {
    pub fn new(limits: Limits<'a>) -> Self {
        ChainLimits {
            limits,
            max_steps: DEFAULT_MAX_STEPS,
            fuel_spent: 0,
        }
    }

    pub fn with_max_steps(mut self, max_steps: usize) -> Self {
        self.max_steps = max_steps;
        self
    }

    pub fn with_fuel_spent(mut self, fuel_spent: u64) -> Self {
        self.fuel_spent = fuel_spent;
        self
    }
}

/// Outcome of a single [`crate::CompiledFn::step`] call.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum StepResult {
    Done(Value),
    Command {
        index: usize,
        command: Command,
    },
    Pipe {
        index: usize,
        terminal: PipeTerminal,
    },
}

/// An IO command paired with its journal step index in a batch frontier.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedCommand {
    pub index: usize,
    pub command: Command,
}

/// A stream terminal paired with its journal step index in a batch frontier.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexedPipe {
    pub index: usize,
    pub terminal: PipeTerminal,
}

/// Outcome of a [`crate::CompiledFn::step_batch`] call.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum BatchStepResult {
    Done(Value),
    Commands(Vec<IndexedCommand>),
    Pipes(Vec<IndexedPipe>),
}

/// Result and fuel consumed by one [`crate::CompiledFn::step_batch`] call.
#[derive(Debug)]
pub struct BatchStepOutcome {
    pub result: Result<BatchStepResult, CallError>,
    pub fuel_used: u64,
}

/// Result and fuel consumed by one [`crate::CompiledFn::step`] call.
#[derive(Debug)]
pub struct StepOutcome {
    pub result: Result<StepResult, CallError>,
    pub fuel_used: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedSnapshot {
    pub(crate) chunks_digest: i64,
    pub(crate) args: Vec<Value>,
    pub(crate) journal: Journal,
    pub(crate) journal_lineage: Option<u64>,
    pub(crate) frames: Vec<CallFrame>,
    pub(crate) stack: Vec<Value>,
    pub(crate) pending_name: Arc<str>,
    pub(crate) pending_args: Vec<Value>,
    pub(crate) pending_pipe: Option<PipeTerminal>,
}

/// In-memory continuation cache for [`crate::CompiledFn::step_cached`].
///
/// Holds the suspended VM frame stack at the last emitted IO command so
/// the next step resumes in O(1) when the journal has grown by one matching
/// entry, falling back to full replay otherwise.
#[derive(Clone, Debug, Default)]
pub struct IoCache {
    pub(crate) snapshot: Option<CachedSnapshot>,
}

impl IoCache {
    /// Creates an empty continuation cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Serializes the continuation cache snapshot to versioned EDN text.
    pub fn to_text(&self) -> String {
        crate::artifact::cache_to_text(self)
    }

    /// Restores a continuation cache snapshot previously serialized by [`IoCache::to_text`].
    pub fn from_text(text: &str) -> Result<Self, crate::ArtifactError> {
        crate::artifact::cache_from_text(text, crate::syntax::SourceLimits::default())
    }

    /// Restores a continuation cache snapshot previously serialized by [`IoCache::to_text`]
    /// under custom [`crate::SourceLimits`].
    pub fn from_text_with(
        text: &str,
        limits: crate::syntax::SourceLimits,
    ) -> Result<Self, crate::ArtifactError> {
        crate::artifact::cache_from_text(text, limits)
    }
}

pub(crate) fn drive_step(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    has_io: bool,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let mut cache = IoCache::new();
    drive_step_cached(
        program,
        args,
        ret_optional,
        has_io,
        journal,
        &mut cache,
        limits,
    )
}

pub(crate) fn drive_step_cached(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    has_io: bool,
    journal: &Journal,
    cache: &mut IoCache,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let start = limits.fuel_spent;
    let mut m = Machine::with_used(program, &limits.limits, start);
    if has_io {
        if let Some(resumed) = try_resume_cache(
            &mut m,
            program,
            &args,
            ret_optional,
            journal,
            cache,
            limits.max_steps,
        ) {
            let fuel_used = m.used.saturating_sub(start);
            m.release_all();
            return StepOutcome {
                result: resumed,
                fuel_used,
            };
        }
    }
    cache.snapshot = None;
    let result = if !has_io {
        match m.call_top(args) {
            Ok(val) => finish_pure(val, ret_optional, journal),
            Err(stop) => Err(map_stop(stop)),
        }
    } else {
        let initial = m.call_top_step(args.clone());
        drive_vm_steps(
            &mut m,
            program,
            &args,
            initial,
            0,
            ret_optional,
            journal,
            Journal::new(),
            cache,
            limits.max_steps,
        )
    };
    let fuel_used = m.used.saturating_sub(start);
    m.release_all();
    StepOutcome { result, fuel_used }
}

pub(crate) fn drive_step_batch(
    program: &Program,
    args: Vec<Value>,
    ret_optional: bool,
    has_io: bool,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> BatchStepOutcome {
    let outcome = drive_step(program, args, ret_optional, has_io, journal, limits);
    let result = outcome.result.map(|r| match r {
        StepResult::Done(v) => BatchStepResult::Done(v),
        StepResult::Command { index, command } => {
            BatchStepResult::Commands(vec![IndexedCommand { index, command }])
        }
        StepResult::Pipe { index, terminal } => {
            BatchStepResult::Pipes(vec![IndexedPipe { index, terminal }])
        }
    });
    BatchStepOutcome {
        result,
        fuel_used: outcome.fuel_used,
    }
}

fn try_resume_cache(
    m: &mut Machine<'_, '_>,
    program: &Program,
    args: &[Value],
    ret_optional: bool,
    journal: &Journal,
    cache: &mut IoCache,
    max_steps: usize,
) -> Option<Result<StepResult, CallError>> {
    let snap = cache.snapshot.take()?;
    let prev_len = snap.journal.len();
    let prefix_matches = snap.journal_lineage == Some(journal.lineage())
        || journal.entries()[..prev_len] == snap.journal.entries()[..];
    if snap.chunks_digest != program.chunks_digest()
        || snap.args != args
        || journal.len() < prev_len
        || !prefix_matches
    {
        return None;
    }
    let Some(entry) = journal.entries().get(prev_len) else {
        if let Some(terminal) = snap.pending_pipe.clone() {
            cache.snapshot = Some(snap);
            return Some(Ok(StepResult::Pipe {
                index: prev_len,
                terminal,
            }));
        }
        let command = Command {
            name: snap.pending_name.to_string(),
            args: snap.pending_args.clone(),
        };
        cache.snapshot = Some(snap);
        return Some(Ok(StepResult::Command {
            index: prev_len,
            command,
        }));
    };
    if let Err(stop) = m.charge_suspended_frames(&snap.frames) {
        return Some(Err(map_stop(stop)));
    }
    let replayed = {
        if let Some(terminal) = &snap.pending_pipe {
            let jcmd = Command {
                name: snap.pending_name.to_string(),
                args: snap.pending_args.clone(),
            };
            replay_pipe_entry(m, prev_len, terminal, &jcmd, entry)
        } else {
            replay_entry(
                m,
                program,
                prev_len,
                &snap.pending_name,
                &snap.pending_args,
                entry,
            )
        }
    };
    let next_step = match replayed {
        Ok(Ok(val)) => m.resume_frames_step(snap.frames, snap.stack, val),
        Ok(Err(fail_val)) => m.resume_frames_fail(snap.frames, snap.stack, fail_val),
        Err(e) => {
            m.release_suspended_frames(&snap.frames);
            return Some(Err(e));
        }
    };
    Some(drive_vm_steps(
        m,
        program,
        args,
        next_step,
        prev_len + 1,
        ret_optional,
        journal,
        snap.journal,
        cache,
        max_steps,
    ))
}

fn finish_pure(val: Value, ret_optional: bool, journal: &Journal) -> Result<StepResult, CallError> {
    if !journal.is_empty() {
        return Err(CallError::Journal {
            index: 0,
            reason: "pure function received non-empty journal".to_string(),
        });
    }
    Ok(StepResult::Done(wrap_optional(val, ret_optional)))
}

fn wrap_optional(v: Value, ret_optional: bool) -> Value {
    if ret_optional && !matches!(v, Value::Option(_)) {
        Value::some(v)
    } else {
        v
    }
}

fn map_stop(stop: Stop) -> CallError {
    match stop {
        Stop::Fuel => CallError::Fuel,
        Stop::Cancelled => CallError::Cancelled,
        Stop::Memory => CallError::Memory,
        Stop::Failed(val) => CallError::Failed(val),
        Stop::Body(reason, pos, source) => CallError::Body {
            reason,
            pos,
            source: source.map(|s| s.to_string()),
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn drive_vm_steps(
    m: &mut Machine<'_, '_>,
    program: &Program,
    args: &[Value],
    mut step_res: Result<VmStep, Stop>,
    mut cmd_index: usize,
    ret_optional: bool,
    journal: &Journal,
    mut snap_journal: Journal,
    cache: &mut IoCache,
    max_steps: usize,
) -> Result<StepResult, CallError> {
    loop {
        match step_res.map_err(map_stop)? {
            VmStep::Done(v) => {
                if cmd_index < journal.len() {
                    return Err(CallError::Journal {
                        index: cmd_index,
                        reason: "journal has extra entries after function completed".to_string(),
                    });
                }
                return Ok(StepResult::Done(wrap_optional(v, ret_optional)));
            }
            VmStep::Suspend {
                pending,
                frames,
                stack,
                ..
            } => {
                if cmd_index >= max_steps {
                    m.release_suspended_frames(&frames);
                    return Err(CallError::Steps);
                }
                match pending {
                    PendingIo::Command {
                        name,
                        args: cmd_args,
                    } => {
                        let Some(entry) = journal.entries().get(cmd_index) else {
                            let have = snap_journal.len();
                            if cmd_index > have {
                                snap_journal.extend_from_slice(&journal.entries()[have..cmd_index]);
                            }
                            cache.snapshot = Some(CachedSnapshot {
                                chunks_digest: program.chunks_digest(),
                                args: args.to_vec(),
                                journal: snap_journal,
                                journal_lineage: Some(journal.lineage()),
                                frames,
                                stack,
                                pending_name: Arc::clone(&name),
                                pending_args: cmd_args.clone(),
                                pending_pipe: None,
                            });
                            return Ok(StepResult::Command {
                                index: cmd_index,
                                command: Command {
                                    name: name.to_string(),
                                    args: cmd_args,
                                },
                            });
                        };
                        match replay_entry(m, program, cmd_index, &name, &cmd_args, entry) {
                            Ok(Ok(val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_step(frames, stack, val);
                            }
                            Ok(Err(fail_val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_fail(frames, stack, fail_val);
                            }
                            Err(e) => {
                                m.release_suspended_frames(&frames);
                                return Err(e);
                            }
                        }
                    }
                    PendingIo::Pipe(terminal) => {
                        let jcmd = terminal.to_journal_command();
                        let Some(entry) = journal.entries().get(cmd_index) else {
                            let have = snap_journal.len();
                            if cmd_index > have {
                                snap_journal.extend_from_slice(&journal.entries()[have..cmd_index]);
                            }
                            cache.snapshot = Some(CachedSnapshot {
                                chunks_digest: program.chunks_digest(),
                                args: args.to_vec(),
                                journal: snap_journal,
                                journal_lineage: Some(journal.lineage()),
                                frames,
                                stack,
                                pending_name: Arc::from(jcmd.name.as_str()),
                                pending_args: jcmd.args,
                                pending_pipe: Some(terminal.clone()),
                            });
                            return Ok(StepResult::Pipe {
                                index: cmd_index,
                                terminal,
                            });
                        };
                        match replay_pipe_entry(m, cmd_index, &terminal, &jcmd, entry) {
                            Ok(Ok(val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_step(frames, stack, val);
                            }
                            Ok(Err(fail_val)) => {
                                cmd_index += 1;
                                step_res = m.resume_frames_fail(frames, stack, fail_val);
                            }
                            Err(e) => {
                                m.release_suspended_frames(&frames);
                                return Err(e);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn replay_entry(
    m: &mut Machine<'_, '_>,
    program: &Program,
    index: usize,
    name: &Arc<str>,
    args: &[Value],
    entry: &JournalEntry,
) -> Result<Result<Value, Value>, CallError> {
    if entry.command != name.as_ref() {
        return Err(CallError::Journal {
            index,
            reason: format!(
                "expected command `{name}`, journal recorded `{}`",
                entry.command
            ),
        });
    }
    if entry.args != args {
        return Err(CallError::Journal {
            index,
            reason: format!("command `{name}` arguments diverged from journal"),
        });
    }
    let sig = program.commands.iter().find(|c| c.name == name.as_ref());
    let is_specialized = sig.is_none()
        && program
            .specialized_commands
            .iter()
            .any(|s| s == name.as_ref());
    if sig.is_none() && !is_specialized {
        return Err(CallError::Journal {
            index,
            reason: format!("command `{name}` is not registered"),
        });
    }
    if let Some(fail_val) = &entry.failed {
        m.alloc(fail_val.heap_bytes()).map_err(map_stop)?;
        return Ok(Err(fail_val.clone()));
    }
    if let Some(err_msg) = &entry.error {
        m.alloc(err_msg.len()).map_err(map_stop)?;
        return Ok(Err(Value::Text(Arc::from(err_msg.as_str()))));
    }
    if let Some(sig) = sig {
        if !sig.ret.matches_value(&entry.result) {
            return Err(CallError::ResultType {
                index,
                command: entry.command.clone(),
            });
        }
    }
    m.alloc(entry.result.heap_bytes()).map_err(map_stop)?;
    Ok(Ok(entry.result.clone()))
}

fn replay_pipe_entry(
    m: &mut Machine<'_, '_>,
    index: usize,
    terminal: &PipeTerminal,
    jcmd: &Command,
    entry: &JournalEntry,
) -> Result<Result<Value, Value>, CallError> {
    if entry.command != jcmd.name {
        return Err(CallError::Journal {
            index,
            reason: format!(
                "expected command `{}`, journal recorded `{}`",
                jcmd.name, entry.command
            ),
        });
    }
    if entry.args != jcmd.args {
        return Err(CallError::Journal {
            index,
            reason: format!("command `{}` arguments diverged from journal", jcmd.name),
        });
    }
    if let Some(fail_val) = &entry.failed {
        m.alloc(fail_val.heap_bytes()).map_err(map_stop)?;
        return Ok(Err(fail_val.clone()));
    }
    if let Some(err_msg) = &entry.error {
        m.alloc(err_msg.len()).map_err(map_stop)?;
        return Ok(Err(Value::Text(Arc::from(err_msg.as_str()))));
    }
    if !terminal.matches_result(&entry.result) {
        return Err(CallError::ResultType {
            index,
            command: entry.command.clone(),
        });
    }
    m.alloc(entry.result.heap_bytes()).map_err(map_stop)?;
    Ok(Ok(entry.result.clone()))
}

pub(crate) fn drive_step_func(
    program: &Program,
    func: &Func,
    args: Vec<Value>,
    journal: &Journal,
    limits: &ChainLimits<'_>,
) -> StepOutcome {
    let start = limits.fuel_spent;
    let mut m = Machine::with_used(program, &limits.limits, start);
    let mut cache = IoCache::new();
    let initial = m.apply_step(&Value::Func(func.clone()), args.clone(), Pos::default());
    let result = drive_vm_steps(
        &mut m,
        program,
        &args,
        initial,
        0,
        false,
        journal,
        Journal::new(),
        &mut cache,
        limits.max_steps,
    );
    let fuel_used = m.used.saturating_sub(start);
    m.release_all();
    StepOutcome { result, fuel_used }
}

enum JournalEncTask<'a> {
    Val(&'a Value),
    Func(&'a Func),
    Pipe(&'a PipeVal),
    Immediate(Value),
    BuildList(usize),
    BuildTuple(usize),
    BuildMap(Vec<crate::value::Key>),
    BuildRecord(Vec<Arc<str>>),
    BuildSome,
    BuildOk,
    BuildErr,
    BuildVariant(Arc<str>, Arc<str>),
    BuildClosure(u32, usize),
    BuildPipe {
        node_count: usize,
        root: Value,
    },
    BuildPipeChain {
        tag: &'static str,
        stage_count: usize,
    },
    BuildPipeExtend {
        base: Value,
        stage_count: usize,
    },
    BuildStage {
        tag: &'static str,
        arg_count: usize,
    },
    BuildHeadFromList(usize),
    BuildHeadOnce,
    BuildHeadIterate,
    BuildHeadUnfold,
    BuildHeadSource(Arc<str>, usize),
}

fn push_journal_pipe_head<'a>(
    head: &'a PipeHead,
    inputs: &[usize],
    tasks: &mut Vec<JournalEncTask<'a>>,
) {
    let input = |index: &usize| journal_node_index(*index);
    match head {
        PipeHead::FromList(l) => {
            let items = l.as_slice();
            tasks.push(JournalEncTask::BuildHeadFromList(items.len()));
            for item in items.iter().rev() {
                tasks.push(JournalEncTask::Val(item));
            }
        }
        PipeHead::Empty => {
            tasks.push(JournalEncTask::Immediate(Value::tuple(vec![
                Value::text("empty"),
                Value::nil(),
            ])));
        }
        PipeHead::Once(v) => {
            tasks.push(JournalEncTask::BuildHeadOnce);
            tasks.push(JournalEncTask::Val(v));
        }
        PipeHead::Iterate { init, step } => {
            tasks.push(JournalEncTask::BuildHeadIterate);
            tasks.push(JournalEncTask::Func(step));
            tasks.push(JournalEncTask::Val(init));
        }
        PipeHead::Unfold { seed, step } => {
            tasks.push(JournalEncTask::BuildHeadUnfold);
            tasks.push(JournalEncTask::Func(step));
            tasks.push(JournalEncTask::Val(seed));
        }
        PipeHead::Source { name, args } => {
            tasks.push(JournalEncTask::BuildHeadSource(name.clone(), args.len()));
            for arg in args.iter().rev() {
                tasks.push(JournalEncTask::Val(arg));
            }
        }
        PipeHead::Merge(_) => {
            tasks.push(JournalEncTask::Immediate(Value::tuple(vec![
                Value::text("merge"),
                Value::list(inputs.iter().map(input).collect()),
            ])));
        }
        PipeHead::Zip(..) => {
            let mut items = vec![Value::text("zip")];
            items.extend(inputs.iter().map(input));
            tasks.push(JournalEncTask::Immediate(Value::tuple(items)));
        }
    }
}

fn push_journal_stages<'a>(
    stages: &[&'a crate::value::PipeStage],
    tasks: &mut Vec<JournalEncTask<'a>>,
) {
    for stage in stages.iter().rev() {
        let args = stage.args();
        let slice = args.as_slice();
        tasks.push(JournalEncTask::BuildStage {
            tag: stage.tag(),
            arg_count: slice.len(),
        });
        for arg in slice.iter().rev() {
            match *arg {
                StageArg::Func(f) => tasks.push(JournalEncTask::Func(f)),
                StageArg::Value(v) => tasks.push(JournalEncTask::Val(v)),
                StageArg::Int(n) => tasks.push(JournalEncTask::Immediate(Value::Int(n))),
            }
        }
    }
}

fn run_journal_encode<'a>(first: JournalEncTask<'a>) -> Value {
    let mut tasks = vec![first];
    let mut out: Vec<Value> = Vec::new();
    while let Some(task) = tasks.pop() {
        match task {
            JournalEncTask::Immediate(v) => out.push(v),
            JournalEncTask::Val(v) => match v {
                Value::Int(_)
                | Value::Float(_)
                | Value::Bool(_)
                | Value::Text(_)
                | Value::Bytes(_)
                | Value::Char(_)
                | Value::Unit
                | Value::Set(_)
                | Value::Opaque(_)
                | Value::Dyn(_) => out.push(v.clone()),
                Value::List(l) => {
                    let items = l.as_slice();
                    tasks.push(JournalEncTask::BuildList(items.len()));
                    for item in items.iter().rev() {
                        tasks.push(JournalEncTask::Val(item));
                    }
                }
                Value::Tuple(items) => {
                    tasks.push(JournalEncTask::BuildTuple(items.len()));
                    for item in items.iter().rev() {
                        tasks.push(JournalEncTask::Val(item));
                    }
                }
                Value::Map(m) => {
                    let mut keys = Vec::with_capacity(m.len());
                    let mut vals = Vec::with_capacity(m.len());
                    for (k, val) in m.iter() {
                        keys.push(k.clone());
                        vals.push(val);
                    }
                    tasks.push(JournalEncTask::BuildMap(keys));
                    for val in vals.into_iter().rev() {
                        tasks.push(JournalEncTask::Val(val));
                    }
                }
                Value::Record(r) => {
                    let mut keys = Vec::with_capacity(r.len());
                    let mut vals = Vec::with_capacity(r.len());
                    for (k, val) in r.iter() {
                        keys.push(Arc::clone(k));
                        vals.push(val);
                    }
                    tasks.push(JournalEncTask::BuildRecord(keys));
                    for val in vals.into_iter().rev() {
                        tasks.push(JournalEncTask::Val(val));
                    }
                }
                Value::Option(None) => out.push(Value::nil()),
                Value::Option(Some(inner)) => {
                    tasks.push(JournalEncTask::BuildSome);
                    tasks.push(JournalEncTask::Val(inner));
                }
                Value::Result(Ok(inner)) => {
                    tasks.push(JournalEncTask::BuildOk);
                    tasks.push(JournalEncTask::Val(inner));
                }
                Value::Result(Err(inner)) => {
                    tasks.push(JournalEncTask::BuildErr);
                    tasks.push(JournalEncTask::Val(inner));
                }
                Value::Variant(variant) => {
                    if let Some(payload) = &variant.payload {
                        tasks.push(JournalEncTask::BuildVariant(
                            Arc::clone(&variant.enum_name),
                            Arc::clone(&variant.tag),
                        ));
                        tasks.push(JournalEncTask::Val(payload));
                    } else {
                        out.push(Value::variant(
                            Arc::clone(&variant.enum_name),
                            Arc::clone(&variant.tag),
                            None,
                        ));
                    }
                }
                Value::Func(f) => tasks.push(JournalEncTask::Func(f)),
                Value::Pipe(p) => tasks.push(JournalEncTask::Pipe(&p.0)),
                Value::Lazy(_) => out.push(Value::text("#<lazy>")),
            },
            JournalEncTask::Func(f) => match &f.0 {
                Callable::Closure { chunk_id, captures } => {
                    tasks.push(JournalEncTask::BuildClosure(*chunk_id, captures.len()));
                    for cap in captures.iter().rev() {
                        tasks.push(JournalEncTask::Val(cap));
                    }
                }
                Callable::Builtin(b) => {
                    out.push(Value::tuple(vec![
                        Value::text("builtin"),
                        Value::text(b.name()),
                    ]));
                }
                Callable::Command(name) => {
                    out.push(Value::tuple(vec![
                        Value::text("command"),
                        Value::Text(name.clone()),
                    ]));
                }
                Callable::PipeSource(name) => {
                    out.push(Value::tuple(vec![
                        Value::text("pipe_source"),
                        Value::Text(name.clone()),
                    ]));
                }
            },
            JournalEncTask::Pipe(p) => {
                let nodes = crate::artifact::pipe_node_table(p);
                let root = journal_node_index(nodes.len() - 1);
                tasks.push(JournalEncTask::BuildPipe {
                    node_count: nodes.len(),
                    root,
                });
                for node in nodes.into_iter().rev() {
                    match node {
                        PipeNode::Chain {
                            head,
                            inputs,
                            stages,
                        } if stages.is_empty() => {
                            push_journal_pipe_head(head, &inputs, &mut tasks);
                        }
                        PipeNode::Chain {
                            head,
                            inputs,
                            stages,
                        } => {
                            tasks.push(JournalEncTask::BuildPipeChain {
                                tag: "chain",
                                stage_count: stages.len(),
                            });
                            push_journal_stages(&stages, &mut tasks);
                            push_journal_pipe_head(head, &inputs, &mut tasks);
                        }
                        PipeNode::Extend { base, stages } => {
                            tasks.push(JournalEncTask::BuildPipeExtend {
                                base: journal_node_index(base),
                                stage_count: stages.len(),
                            });
                            push_journal_stages(&stages, &mut tasks);
                        }
                    }
                }
            }
            JournalEncTask::BuildList(n) => {
                let items = out.split_off(out.len() - n);
                out.push(Value::list(items));
            }
            JournalEncTask::BuildTuple(n) => {
                let items = out.split_off(out.len() - n);
                out.push(Value::tuple(items));
            }
            JournalEncTask::BuildMap(keys) => {
                let vals = out.split_off(out.len() - keys.len());
                let mut m = imbl::OrdMap::new();
                for (k, v) in keys.into_iter().zip(vals) {
                    m.insert(k, v);
                }
                out.push(Value::Map(m));
            }
            JournalEncTask::BuildRecord(keys) => {
                let vals = out.split_off(out.len() - keys.len());
                let mut r = std::collections::BTreeMap::new();
                for (k, v) in keys.into_iter().zip(vals) {
                    r.insert(k, v);
                }
                out.push(Value::Record(Arc::new(r)));
            }
            JournalEncTask::BuildSome => {
                let inner = out.pop().expect("some inner");
                out.push(Value::some(inner));
            }
            JournalEncTask::BuildOk => {
                let inner = out.pop().expect("ok inner");
                out.push(Value::ok(inner));
            }
            JournalEncTask::BuildErr => {
                let inner = out.pop().expect("err inner");
                out.push(Value::err(inner));
            }
            JournalEncTask::BuildVariant(enum_name, tag) => {
                let payload = out.pop().expect("variant payload");
                out.push(Value::variant(enum_name, tag, Some(payload)));
            }
            JournalEncTask::BuildClosure(chunk_id, n) => {
                let captures = out.split_off(out.len() - n);
                out.push(Value::tuple(vec![
                    Value::text("closure"),
                    Value::Int(i64::from(chunk_id)),
                    Value::list(captures),
                ]));
            }
            JournalEncTask::BuildPipe { node_count, root } => {
                let nodes = out.split_off(out.len() - node_count);
                out.push(Value::tuple(vec![
                    Value::text("pipes"),
                    Value::list(nodes),
                    root,
                ]));
            }
            JournalEncTask::BuildPipeChain { tag, stage_count } => {
                let stages = out.split_off(out.len() - stage_count);
                let from = out.pop().expect("pipe chain head");
                out.push(Value::tuple(vec![
                    Value::text(tag),
                    from,
                    Value::list(stages),
                ]));
            }
            JournalEncTask::BuildPipeExtend { base, stage_count } => {
                let stages = out.split_off(out.len() - stage_count);
                out.push(Value::tuple(vec![
                    Value::text("extend"),
                    base,
                    Value::list(stages),
                ]));
            }
            JournalEncTask::BuildStage { tag, arg_count } => {
                let args = out.split_off(out.len() - arg_count);
                let mut items = Vec::with_capacity(1 + arg_count.max(1));
                items.push(Value::text(tag));
                if args.is_empty() {
                    items.push(Value::nil());
                } else {
                    items.extend(args);
                }
                out.push(Value::tuple(items));
            }
            JournalEncTask::BuildHeadFromList(n) => {
                let items = out.split_off(out.len() - n);
                out.push(Value::tuple(vec![
                    Value::text("from_list"),
                    Value::list(items),
                ]));
            }
            JournalEncTask::BuildHeadOnce => {
                let v = out.pop().expect("once val");
                out.push(Value::tuple(vec![Value::text("once"), v]));
            }
            JournalEncTask::BuildHeadIterate => {
                let step = out.pop().expect("iterate step");
                let init = out.pop().expect("iterate init");
                out.push(Value::tuple(vec![Value::text("iterate"), init, step]));
            }
            JournalEncTask::BuildHeadUnfold => {
                let step = out.pop().expect("unfold step");
                let seed = out.pop().expect("unfold seed");
                out.push(Value::tuple(vec![Value::text("unfold"), seed, step]));
            }
            JournalEncTask::BuildHeadSource(name, n) => {
                let args = out.split_off(out.len() - n);
                out.push(Value::tuple(vec![
                    Value::text("source"),
                    Value::Text(name),
                    Value::list(args),
                ]));
            }
        }
    }
    out.pop().expect("journal encode root")
}

fn encode_journal_value(v: &Value) -> Value {
    run_journal_encode(JournalEncTask::Val(v))
}

fn encode_journal_func(f: &Func) -> Value {
    run_journal_encode(JournalEncTask::Func(f))
}

fn encode_journal_pipe(p: &PipeVal) -> Value {
    run_journal_encode(JournalEncTask::Pipe(p))
}

fn journal_node_index(index: usize) -> Value {
    Value::Int(i64::try_from(index).unwrap_or(i64::MAX))
}

fn is_pure_data_value(root: &Value) -> bool {
    let mut stack = vec![root];
    while let Some(v) = stack.pop() {
        match v {
            Value::Int(_)
            | Value::Float(_)
            | Value::Bool(_)
            | Value::Text(_)
            | Value::Bytes(_)
            | Value::Char(_)
            | Value::Unit
            | Value::Set(_)
            | Value::Opaque(_)
            | Value::Dyn(_)
            | Value::Option(None) => {}
            Value::Option(Some(inner)) => stack.push(inner),
            Value::Result(Ok(inner) | Err(inner)) => stack.push(inner),
            Value::List(l) => stack.extend(l.as_slice().iter()),
            Value::Tuple(items) => {
                if items.len() < 2 {
                    return false;
                }
                stack.extend(items.iter());
            }
            Value::Map(m) => stack.extend(m.values()),
            Value::Record(r) => stack.extend(r.values()),
            Value::Variant(variant) => {
                if variant.enum_name.is_empty() || variant.tag.is_empty() {
                    return false;
                }
                if let Some(payload) = &variant.payload {
                    stack.push(payload);
                }
            }
            Value::Func(_) | Value::Pipe(_) | Value::Lazy(_) => return false,
        }
    }
    true
}

fn matches_init_shape(init: &Value, v: &Value) -> bool {
    if !is_pure_data_value(v) {
        return false;
    }
    let mut stack = vec![(init, v)];
    while let Some((a, b)) = stack.pop() {
        match (a, b) {
            (Value::Int(_), Value::Int(_))
            | (Value::Float(_), Value::Float(_))
            | (Value::Bool(_), Value::Bool(_))
            | (Value::Text(_), Value::Text(_))
            | (Value::Char(_), Value::Char(_))
            | (Value::Unit, Value::Unit)
            | (Value::List(_), Value::List(_))
            | (Value::Map(_), Value::Map(_))
            | (Value::Set(_), Value::Set(_))
            | (Value::Option(_), Value::Option(_))
            | (Value::Dyn(_), Value::Dyn(_))
            | (Value::Result(_), Value::Result(_)) => {}
            (Value::Tuple(ta), Value::Tuple(tb)) => {
                if ta.len() != tb.len() {
                    return false;
                }
                stack.extend(ta.iter().zip(tb.iter()));
            }
            (Value::Record(ra), Value::Record(rb)) => {
                if ra.len() != rb.len() {
                    return false;
                }
                for ((ka, va), (kb, vb)) in ra.iter().zip(rb.iter()) {
                    if ka != kb {
                        return false;
                    }
                    stack.push((va, vb));
                }
            }
            (Value::Variant(va), Value::Variant(vb)) => {
                if va.enum_name != vb.enum_name {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

impl PipeTerminal {
    /// Converts this stream terminal AST into a deterministic [`Command`]
    /// descriptor suitable for recording and verifying a single terminal entry
    /// in [`Journal`].
    pub fn to_journal_command(&self) -> Command {
        match self {
            PipeTerminal::Fold { pipe, init, step } => Command {
                name: "pipe/fold".to_string(),
                args: vec![
                    encode_journal_pipe(pipe),
                    encode_journal_value(init),
                    encode_journal_func(step),
                ],
            },
            PipeTerminal::Collect(pipe) => Command {
                name: "pipe/collect".to_string(),
                args: vec![encode_journal_pipe(pipe)],
            },
            PipeTerminal::First(pipe) => Command {
                name: "pipe/first".to_string(),
                args: vec![encode_journal_pipe(pipe)],
            },
            PipeTerminal::Count(pipe) => Command {
                name: "pipe/count".to_string(),
                args: vec![encode_journal_pipe(pipe)],
            },
            PipeTerminal::ForEach { pipe, action } => Command {
                name: "pipe/for-each".to_string(),
                args: vec![encode_journal_pipe(pipe), encode_journal_func(action)],
            },
        }
    }

    pub(crate) fn matches_result(&self, result: &Value) -> bool {
        match self {
            PipeTerminal::Fold { init, .. } => matches_init_shape(init, result),
            PipeTerminal::Collect(_) => {
                matches!(result, Value::List(_)) && is_pure_data_value(result)
            }
            PipeTerminal::First(_) => {
                matches!(result, Value::Option(_)) && is_pure_data_value(result)
            }
            PipeTerminal::Count(_) | PipeTerminal::ForEach { .. } => {
                matches!(result, Value::Int(_))
            }
        }
    }
}

#[cfg(test)]
mod walk_tests;

#[cfg(test)]
mod command_enum_tests {
    use super::*;

    #[test]
    fn given_command_type_enum_type_when_inspected_and_matched_then_wraps_scalar_boundary_enum() {
        let variants = BTreeMap::from([
            ("Pending".to_string(), None),
            ("Done".to_string(), Some(BoundaryType::Int)),
        ]);
        let cmd_ty = CommandType::enum_type("Status", variants.clone());
        assert_eq!(
            cmd_ty,
            CommandType::Scalar(BoundaryType::Enum {
                name: "Status".to_string(),
                variants,
            })
        );

        let pending = Value::variant("Status", "Pending", None);
        let done = Value::variant("Status", "Done", Some(Value::Int(42)));
        let wrong = Value::variant("Status", "Done", Some(Value::text("no")));

        assert!(cmd_ty.matches_value(&pending));
        assert!(cmd_ty.matches_value(&done));
        assert!(!cmd_ty.matches_value(&wrong));

        let open_cmd = CommandType::open_record(BTreeMap::from([(
            "id".to_string(),
            CommandType::Scalar(BoundaryType::Int),
        )]));
        let rec_ok = Value::record(BTreeMap::from([
            (Arc::from("id"), Value::Int(1)),
            (Arc::from("status"), done),
        ]));
        let rec_bad = Value::record(BTreeMap::from([
            (Arc::from("id"), Value::Int(1)),
            (
                Arc::from("status"),
                Value::variant("Status", "Bad", Some(Value::Char('x'))),
            ),
        ]));
        assert!(open_cmd.matches_value(&rec_ok));
        assert!(!open_cmd.matches_value(&rec_bad));
    }

    #[test]
    fn given_command_type_opaque_when_matched_rendered_and_converted_then_rules_hold() {
        let cmd_ty = CommandType::opaque("pg/timestamptz");
        assert_eq!(cmd_ty, CommandType::Opaque("pg/timestamptz".to_string()));
        assert_eq!(cmd_ty.to_string(), "pg/timestamptz");
        assert_eq!(format!("{cmd_ty:?}"), "Opaque(\"pg/timestamptz\")");

        let ok_val = Value::opaque_bytes("pg/timestamptz", [1u8, 2]);
        let wrong_val = Value::opaque_bytes("Uuid", [1u8, 2]);
        assert!(cmd_ty.matches_value(&ok_val));
        assert!(!cmd_ty.matches_value(&wrong_val));
        assert!(!cmd_ty.matches_value(&Value::Int(1)));

        assert!(CommandType::Any.matches_value(&ok_val));
        assert!(!CommandType::Any.matches_value(&Value::opaque_bytes("", [1u8])));

        let mut arena = crate::types::TypeArena::new();
        let name_id = arena.intern_name("pg/timestamptz");
        let expected_id = arena.intern_opaque(name_id);
        assert_eq!(cmd_ty.to_type_id(&mut arena), expected_id);

        let sig = CommandSig::new("ts/now", vec![cmd_ty.clone()], cmd_ty);
        assert!(sig.validate("command").is_ok());
    }
}
