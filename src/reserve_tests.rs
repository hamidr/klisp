#[cfg(feature = "modules")]
mod module_reservations {
    use crate::{declare_module, Dialect};

    const MODULE: &str = "calc";

    fn reserving_is() -> Dialect {
        Dialect::new().reserve_names(["is"])
    }

    fn assert_refused_at(dialect: &Dialect, source: &str, name: &str, file: &str, line: u32) {
        let diagnostic = declare_module(dialect, MODULE, source)
            .expect_err("a module defining or binding a reserved name is refused");
        assert_eq!(
            diagnostic.message,
            format!("`{name}` is a reserved name: `{file}` line {line} cannot define or bind it"),
            "{source}"
        );
        assert_eq!(diagnostic.pos.map(|pos| pos.line), Some(line), "{source}");
    }

    fn assert_refused(dialect: &Dialect, source: &str, line: u32) {
        assert_refused_at(dialect, source, "is", MODULE, line);
    }

    fn assert_declared(dialect: &Dialect, source: &str) {
        if let Err(diagnostic) = declare_module(dialect, MODULE, source) {
            panic!("{}", diagnostic.render(MODULE, source));
        }
    }

    #[test]
    fn given_no_reserved_names_when_a_module_defines_and_binds_is_then_it_declares() {
        assert_declared(
            &Dialect::new(),
            "(def is (fn [x] x))\n(def f (fn [x] (let [is x] is)))",
        );
    }

    #[test]
    fn given_is_reserved_when_a_module_uses_other_names_then_it_declares() {
        assert_declared(
            &reserving_is(),
            "(def id (fn [x] x))\n(def f (fn [y] (let [z (id y)] z)))",
        );
    }

    #[test]
    fn given_is_reserved_when_a_top_level_def_is_named_is_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(def id (fn [x] x))\n(def is (fn [x] x))",
            2,
        );
    }

    #[test]
    fn given_is_reserved_when_a_let_binds_is_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(def f\n  (fn [x]\n    (let [is x] is)))",
            3,
        );
    }

    #[test]
    fn given_is_reserved_when_a_fn_parameter_is_named_is_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(def f\n  (fn [x is] x))", 2);
    }

    #[test]
    fn given_is_reserved_when_a_hinted_fn_parameter_is_named_is_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(def f (fn ^int [^int is] 1))", 1);
    }

    #[test]
    fn given_is_reserved_when_a_destructured_fn_parameter_binds_is_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(def f (fn [[a is]] a))", 1);
    }

    #[test]
    fn given_is_reserved_when_a_loop_binds_is_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(def f (fn ^int [^int n]\n  (loop [is n] (if (= is 0) 0 (recur (- is 1))))))",
            2,
        );
    }

    #[test]
    fn given_is_reserved_when_a_match_arm_binds_is_as_a_name_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(def f (fn [x] (match x is is)))", 1);
    }

    #[test]
    fn given_is_reserved_when_a_match_arm_binds_is_inside_some_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(def f (fn [x] (match x nil 0 (some is) is)))",
            1,
        );
    }

    #[test]
    fn given_is_reserved_when_a_match_arm_binds_is_inside_cons_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(def f (fn [xs] (match xs (cons h is) h '() 0)))",
            1,
        );
    }

    #[test]
    fn given_is_reserved_when_a_match_arm_binds_is_inside_a_tuple_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(def f (fn [p] (match p [a is] a)))", 1);
    }

    #[test]
    fn given_is_reserved_when_a_let_record_pattern_binds_is_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(def f (fn [r] (let [{:k is} r] is)))", 1);
    }

    #[test]
    fn given_is_reserved_when_a_keys_pattern_binds_is_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(def f (fn [r] (let [{:keys [is]} r] is)))",
            1,
        );
    }

    #[test]
    fn given_is_reserved_when_a_variant_payload_pattern_binds_is_then_the_module_is_refused() {
        assert_refused(
            &reserving_is(),
            "(defdata Box (Full int) Empty)\n(def f (fn [^Box b] (match b (Box/Full is) is Box/Empty 0)))",
            2,
        );
    }

    #[test]
    fn given_is_reserved_when_a_let_binding_vector_is_hinted_or_quoted_then_the_module_is_refused()
    {
        for source in [
            "(def f (fn [x] (let ^int [is x] is)))",
            "(def f (fn [x] (let '[is x] is)))",
            "(def f (fn [x] (let ' [is x] is)))",
        ] {
            assert_refused(&reserving_is(), source, 1);
        }
    }

    #[test]
    fn given_is_reserved_when_quoted_list_code_binds_is_then_the_module_is_refused() {
        for source in [
            "(def f (fn [x] '((let [is x] is))))",
            "(def f (fn [x] '(((fn [is] is) x))))",
            "(def f (fn [x] #{'((match x is is))}))",
        ] {
            assert_refused(&reserving_is(), source, 1);
        }
    }

    #[test]
    fn given_is_reserved_when_a_def_head_fn_is_hinted_or_quoted_then_the_module_is_refused() {
        for source in [
            "(def f (^int fn [is] is))",
            "(def f (^ int fn [is] is))",
            "(def f (' fn [is] is))",
        ] {
            assert_refused(&reserving_is(), source, 1);
        }
    }

    #[test]
    fn given_is_reserved_when_deftype_names_is_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(deftype is int)\n(def f (fn [x] x))", 1);
    }

    #[test]
    fn given_is_reserved_when_defdata_names_its_type_is_then_the_module_is_refused() {
        assert_refused(&reserving_is(), "(defdata is A B)\n(def f (fn [x] x))", 1);
    }

    #[test]
    fn given_a_reserved_constructor_name_when_defdata_declares_it_then_the_module_is_refused() {
        assert_refused_at(
            &Dialect::new().reserve_names(["Mode/done"]),
            "(def f (fn [x] x))\n(defdata Mode (done int) Idle)",
            "Mode/done",
            MODULE,
            2,
        );
    }

    #[cfg(feature = "include")]
    #[test]
    fn given_a_reserved_name_when_an_included_source_binds_it_then_the_diagnostic_names_that_source_and_line(
    ) {
        let dialect = reserving_is().with_loader(|name| match name {
            "helpers.klisp" => Ok("(deftype Pair [int int])\n(deftype is int)".to_string()),
            other => Err(format!("unknown include: {other}")),
        });
        assert_refused_at(
            &dialect,
            "(include \"helpers.klisp\")\n(def f (fn [x] x))",
            "is",
            "helpers.klisp",
            2,
        );
    }

    #[cfg(feature = "macros")]
    mod macros {
        use super::{assert_declared, assert_refused, reserving_is};
        use crate::Dialect;

        #[test]
        fn given_is_reserved_when_defsyntax_names_is_then_the_module_is_refused() {
            assert_refused(
                &reserving_is(),
                "(def f (fn [x] x))\n(defsyntax is ([?x] ?x))",
                2,
            );
        }

        #[test]
        fn given_is_reserved_when_a_macro_produces_a_def_named_is_then_the_module_is_refused() {
            assert_refused(
                &reserving_is().with_module_prelude(),
                "(def f (fn [x] x))\n(defn is [x] x)",
                2,
            );
        }

        #[test]
        fn given_is_reserved_when_a_user_macro_binds_a_written_is_then_the_module_is_refused() {
            assert_refused(
                &reserving_is(),
                "(defsyntax bind ([(?n ?v) ?body] (let [?n ?v] ?body)))\n(def f (fn [x]\n  (bind (is x) is)))",
                3,
            );
        }

        #[test]
        fn given_is_reserved_when_a_macro_puts_a_written_is_in_a_hinted_fn_head_then_the_module_is_refused(
        ) {
            assert_refused(
                &reserving_is(),
                "(defsyntax mk ([?n (?f) (?p) ?body] (def ?n (^int ?f [?p] ?body))))\n(mk g (fn) (is) 1)",
                2,
            );
        }

        #[test]
        fn given_is_reserved_when_as_arrow_if_let_or_when_let_bind_is_then_the_module_is_refused() {
            let dialect = reserving_is().with_core_prelude();
            for source in [
                "(def f (fn ^int [^int x] (as-> x is (+ is 1))))",
                "(def f (fn [o] (if_let [is o] is 0)))",
                "(def f (fn [o] (when_let [is o] is)))",
            ] {
                assert_refused(&dialect, source, 1);
            }
        }

        #[test]
        fn given_is_reserved_when_a_user_macro_template_binds_is_itself_then_the_module_is_refused_at_the_template_line(
        ) {
            for template in [
                "(let [is (fn [x] x)] (is 2))",
                "((fn [is] (is 2)) (fn [x] x))",
                "(match (some (fn [x] x)) (some is) (is 2) nil 0)",
                "(loop [is 2] (if (= is 0) 0 (recur (- is 1))))",
                "(let [{:keys [is]} {:is 2}] is)",
                "(let [[a is] [1 2]] is)",
            ] {
                assert_refused(
                    &reserving_is(),
                    &format!(
                        "(def g (fn [] 1))\n(defsyntax rig\n  ([] {template}))\n(def f (fn [] (rig)))"
                    ),
                    3,
                );
            }
        }

        #[test]
        fn given_is_reserved_when_a_user_macro_template_binds_other_names_then_the_module_declares()
        {
            assert_declared(
                &reserving_is(),
                "(defsyntax rig ([?x] (let [k ?x] (+ k 1))))\n(def f (fn [] (rig 2)))",
            );
        }

        #[cfg(feature = "include")]
        #[test]
        fn given_is_reserved_when_an_included_macro_template_binds_is_then_the_diagnostic_names_the_include(
        ) {
            let dialect = reserving_is().with_loader(|name| match name {
                "rigs.klisp" => {
                    Ok("(deftype N int)\n(defsyntax rig ([] (let [is 1] is)))".to_string())
                }
                other => Err(format!("unknown include: {other}")),
            });
            super::assert_refused_at(
                &dialect,
                "(include \"rigs.klisp\")\n(def f (fn [] (rig)))",
                "is",
                "rigs.klisp",
                2,
            );
        }

        #[test]
        fn given_a_prelude_template_binder_is_reserved_when_its_macro_is_used_then_the_module_declares(
        ) {
            assert_declared(
                &Dialect::new()
                    .with_core_prelude()
                    .reserve_names(["v", "some->"]),
                "(def f (fn [o] (some-> o (+ 1))))",
            );
        }
    }
}

mod declaration_reservations {
    use crate::{declare_with, Dialect};

    const DECL: &str = "calc";

    fn reserving_is() -> Dialect {
        Dialect::new().reserve_names(["is"])
    }

    fn assert_refused_at(
        dialect: &Dialect,
        decl_name: &str,
        source: &str,
        reserved_name: &str,
        file: &str,
        line: u32,
    ) {
        let diagnostic = declare_with(dialect, decl_name, source)
            .expect_err("a declaration defining or binding a reserved name is refused");
        assert_eq!(
            diagnostic.message,
            format!(
                "`{reserved_name}` is a reserved name: `{file}` line {line} cannot define or bind it"
            ),
            "{source}"
        );
        assert_eq!(diagnostic.pos.map(|pos| pos.line), Some(line), "{source}");
    }

    fn assert_refused(dialect: &Dialect, source: &str, line: u32) {
        assert_refused_at(dialect, DECL, source, "is", DECL, line);
    }

    fn assert_declared(dialect: &Dialect, name: &str, source: &str) {
        if let Err(diagnostic) = declare_with(dialect, name, source) {
            panic!("{}", diagnostic.render(name, source));
        }
    }

    #[test]
    fn given_no_reserved_names_when_declare_with_binds_is_then_it_declares() {
        assert_declared(&Dialect::new(), "is", "(fn [^int x] (let [is x] is))");
    }

    #[test]
    fn given_is_reserved_when_declare_with_uses_other_names_then_it_declares() {
        assert_declared(&reserving_is(), DECL, "(fn [y] (let [z (+ y 1)] z))");
    }

    #[test]
    fn given_is_reserved_when_declare_with_top_level_name_is_reserved_then_it_is_refused() {
        assert_refused_at(&reserving_is(), "is", "(fn [x] x)", "is", "is", 1);
    }

    #[test]
    fn given_builtin_name_reserved_when_declare_with_calls_it_then_it_declares() {
        let dialect = Dialect::new().reserve_names(["+"]);
        assert_declared(&dialect, DECL, "(fn ^int [^int x] (+ x 1))");
    }

    #[test]
    fn given_is_reserved_when_declare_with_fn_parameter_binds_is_then_it_is_refused() {
        assert_refused(&reserving_is(), "(fn [x\n is] x)", 2);
        assert_refused(&reserving_is(), "(fn ^int [^int is] 1)", 1);
        assert_refused(&reserving_is(), "(fn [[a is]] a)", 1);
    }

    #[test]
    fn given_is_reserved_when_declare_with_let_binds_is_then_it_is_refused() {
        assert_refused(&reserving_is(), "(fn [x]\n  (let [is x] is))", 2);
        assert_refused(&reserving_is(), "(fn [r] (let [{:k is} r] is))", 1);
        assert_refused(&reserving_is(), "(fn [r] (let [{:keys [is]} r] is))", 1);
    }

    #[test]
    fn given_is_reserved_when_declare_with_loop_binds_is_then_it_is_refused() {
        assert_refused(
            &reserving_is(),
            "(fn ^int [^int n]\n  (loop [is n] (if (= is 0) 0 (recur (- is 1)))))",
            2,
        );
    }

    #[test]
    fn given_is_reserved_when_declare_with_match_binds_is_then_it_is_refused() {
        assert_refused(&reserving_is(), "(fn [x] (match x is is))", 1);
        assert_refused(&reserving_is(), "(fn [x] (match x nil 0 (some is) is))", 1);
        assert_refused(
            &reserving_is(),
            "(fn [xs] (match xs (cons h is) h '() 0))",
            1,
        );
        assert_refused(&reserving_is(), "(fn [p] (match p [a is] a))", 1);
    }

    #[test]
    fn given_is_reserved_when_declare_with_recover_binds_is_then_it_is_refused() {
        assert_refused(
            &reserving_is(),
            "(fn ^text []\n  (recover (fail \"boom\") is is))",
            2,
        );
    }

    #[cfg(feature = "include")]
    mod include {
        use super::{assert_refused_at, reserving_is, DECL};
        use crate::Dialect;

        #[test]
        fn given_is_reserved_when_included_deftype_names_is_then_declare_with_refuses_it() {
            let dialect = reserving_is().with_loader(|name| match name {
                "types.klisp" => Ok("(deftype Pair [int int])\n(deftype is int)".to_string()),
                other => Err(format!("unknown include: {other}")),
            });
            assert_refused_at(
                &dialect,
                DECL,
                "(include \"types.klisp\")\n(fn [x] x)",
                "is",
                "types.klisp",
                2,
            );
        }

        #[test]
        fn given_is_reserved_when_included_defdata_type_or_ctor_is_reserved_then_declare_with_refuses_it(
        ) {
            let type_dialect = reserving_is().with_loader(|name| match name {
                "types.klisp" => Ok("(defdata is A B)".to_string()),
                other => Err(format!("unknown include: {other}")),
            });
            assert_refused_at(
                &type_dialect,
                DECL,
                "(include \"types.klisp\")\n(fn [x] x)",
                "is",
                "types.klisp",
                1,
            );

            let ctor_dialect = Dialect::new()
                .reserve_names(["Mode/done"])
                .with_loader(|name| match name {
                    "types.klisp" => {
                        Ok("(deftype N int)\n(defdata Mode (done int) Idle)".to_string())
                    }
                    other => Err(format!("unknown include: {other}")),
                });
            assert_refused_at(
                &ctor_dialect,
                DECL,
                "(include \"types.klisp\")\n(fn [x] x)",
                "Mode/done",
                "types.klisp",
                2,
            );
        }
    }

    #[cfg(feature = "macros")]
    mod macros {
        #[cfg(feature = "include")]
        use super::assert_refused_at;
        use super::{assert_declared, assert_refused, reserving_is, DECL};
        use crate::Dialect;

        #[test]
        fn given_is_reserved_when_declare_with_local_defsyntax_names_is_then_it_is_refused() {
            assert_refused(&reserving_is(), "(defsyntax is ([?x] ?x))\n(fn [x] x)", 1);
        }

        #[test]
        fn given_is_reserved_when_declare_with_user_macro_template_binds_is_then_it_is_refused() {
            for template in [
                "(let [is (fn [x] x)] (is 2))",
                "((fn [is] (is 2)) (fn [x] x))",
                "(match (some (fn [x] x)) (some is) (is 2) nil 0)",
                "(loop [is 2] (if (= is 0) 0 (recur (- is 1))))",
                "(recover (fail \"boom\") is is)",
            ] {
                assert_refused(
                    &reserving_is(),
                    &format!("(defsyntax rig\n  ([] {template}))\n(fn [] (rig))"),
                    2,
                );
            }
        }

        #[test]
        fn given_is_reserved_when_core_prelude_macros_bind_written_is_then_declare_with_refuses_it()
        {
            let dialect = reserving_is().with_core_prelude();
            for source in [
                "(fn ^int [^int x] (as-> x is (+ is 1)))",
                "(fn [o] (if_let [is o] is 0))",
                "(fn [o] (when_let [is o] is))",
            ] {
                assert_refused(&dialect, source, 1);
            }
        }

        #[test]
        fn given_prelude_template_binder_and_macro_name_reserved_when_used_in_declare_with_then_it_declares(
        ) {
            let dialect = Dialect::new()
                .with_core_prelude()
                .reserve_names(["v", "some->"]);
            assert_declared(&dialect, DECL, "(fn [o] (some-> o (+ 1)))");
        }

        #[cfg(feature = "include")]
        #[test]
        fn given_is_reserved_when_included_defsyntax_or_template_binds_is_then_declare_with_names_the_include(
        ) {
            let def_dialect = reserving_is().with_loader(|name| match name {
                "macros.klisp" => Ok("(deftype N int)\n(defsyntax is ([?x] ?x))".to_string()),
                other => Err(format!("unknown include: {other}")),
            });
            assert_refused_at(
                &def_dialect,
                DECL,
                "(include \"macros.klisp\")\n(fn [x] x)",
                "is",
                "macros.klisp",
                2,
            );

            let tmpl_dialect = reserving_is().with_loader(|name| match name {
                "rigs.klisp" => {
                    Ok("(deftype N int)\n(defsyntax rig ([] (let [is 1] is)))".to_string())
                }
                other => Err(format!("unknown include: {other}")),
            });
            assert_refused_at(
                &tmpl_dialect,
                DECL,
                "(include \"rigs.klisp\")\n(fn [] (rig))",
                "is",
                "rigs.klisp",
                2,
            );
        }
    }
}
