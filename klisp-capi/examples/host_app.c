/* examples/host_app.rs ported to the raw C ABI in klisp.h: klisp as a policy engine and durable
 * workflow runner. ctest runs it as host_app_c and compares its output with tests/host_app.expected. */
#include "klisp.h"

#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(KLISP_FEATURE_IO) && defined(KLISP_FEATURE_MACROS) && \
    defined(KLISP_FEATURE_MODULES) && defined(KLISP_FEATURE_INCLUDE)

static const char PRICING_INCLUDE[] =
    "\n"
    "        (defsyntax clamp_min\n"
    "          ([?val ?floor]\n"
    "           (let [v ?val f ?floor]\n"
    "             (if (< v f) f v))))\n"
    "\n"
    "        (def private_tag_list\n"
    "          (fn [a b] (cons a (cons b '()))))\n"
    "\n"
    "        (def apply_vip_discount\n"
    "          (fn [^int amount ^bool vip]\n"
    "            (if vip\n"
    "              (clamp_min (- amount 30) 0)\n"
    "              amount)))\n"
    "    ";

static const char HOST_MODULE_SOURCE[] =
    "\n"
    "        (include \"pricing.klisp\")\n"
    "\n"
    "        (def approve_order\n"
    "          (pred [^int amount ^bool vip]\n"
    "            (let [tags (private_tag_list \"order\" \"checked\")\n"
    "                  net  (apply_vip_discount amount vip)]\n"
    "              (and (not (is_nil (car tags)))\n"
    "                   (<= net 500)))))\n"
    "\n"
    "        (def compute_net_total\n"
    "          (fn [^int amount ^bool vip]\n"
    "            (apply_vip_discount amount vip)))\n"
    "\n"
    "        (def enrich_order\n"
    "          (fn [^text user_id ^int order_id]\n"
    "            (let [tier (fetch_profile user_id)\n"
    "                  risk_band (fetch_risk_band order_id)]\n"
    "              (str tier \":\" risk_band))))\n"
    "\n"
    "        (def process_checkout\n"
    "          (fn [^int order_id ^int amount]\n"
    "            (recover\n"
    "              (let [tx_id (charge_card order_id amount)\n"
    "                    _     (record_audit order_id \"paid\")]\n"
    "                (str \"paid:\" (if (> tx_id 0) \"9001\" \"0\")))\n"
    "              err\n"
    "                (do\n"
    "                  (record_audit order_id err)\n"
    "                  (str \"queued_retry:\" err)))))\n"
    "    ";

static const char BAD_MODULE_SOURCE[] =
    "(def broken_total\n  (fn [^int amount]\n    (+ amount missing_rate)))\n";

static void die(const char *what) {
  fprintf(stderr, "host_app: %s\n", what);
  exit(EXIT_FAILURE);
}

static void expect_ok(klisp_status status, klisp_error **error, const char *what) {
  const char *text = NULL;
  size_t len = 0;
  if (status == KLISP_STATUS_OK) {
    return;
  }
  klisp_error_get_message(*error, &text, &len);
  fprintf(stderr, "host_app: %s failed (status %d): %.*s\n", what, (int)status, (int)len,
          text != NULL ? text : "");
  klisp_error_free(*error);
  exit(EXIT_FAILURE);
}

static bool text_equals(const char *text, size_t len, const char *expected) {
  return len == strlen(expected) && memcmp(text, expected, len) == 0;
}

static const char *string_text(const klisp_string *string, size_t *len) {
  const char *text = NULL;
  if (klisp_string_get_text(string, &text, len) != KLISP_STATUS_OK) {
    die("klisp_string_get_text failed");
  }
  return text;
}

static klisp_value *int_value(int64_t value) {
  klisp_value *out = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_value_new_int(value, &out, &error), &error, "klisp_value_new_int");
  return out;
}

static klisp_value *bool_value(bool value) {
  klisp_value *out = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_value_new_bool(value, &out, &error), &error, "klisp_value_new_bool");
  return out;
}

static klisp_value *text_value(const char *text) {
  klisp_value *out = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_value_new_text(text, strlen(text), &out, &error), &error,
            "klisp_value_new_text");
  return out;
}

struct byte_budget {
  size_t limit;
  size_t used;
};

static bool byte_budget_charge(void *user_data, size_t bytes) {
  struct byte_budget *budget = user_data;
  size_t next = bytes > SIZE_MAX - budget->used ? SIZE_MAX : budget->used + bytes;
  if (next > budget->limit) {
    return false;
  }
  budget->used = next;
  return true;
}

static void byte_budget_release(void *user_data, size_t bytes) {
  struct byte_budget *budget = user_data;
  budget->used = bytes > budget->used ? 0 : budget->used - bytes;
}

static void load_include(void *user_data, const char *name, size_t name_len,
                         klisp_loader_result *result) {
  char message[128];
  int written = 0;
  (void)user_data;
  if (text_equals(name, name_len, "pricing.klisp")) {
    klisp_loader_result_set_text(result, PRICING_INCLUDE, sizeof PRICING_INCLUDE - 1, NULL);
    return;
  }
  written = snprintf(message, sizeof message, "unknown include `%.*s`", (int)name_len, name);
  if (written < 0) {
    written = 0;
  }
  klisp_loader_result_set_error(
      result, message, (size_t)written < sizeof message ? (size_t)written : sizeof message - 1,
      NULL);
}

static klisp_type *scalar_type(klisp_status (*make)(klisp_type **, klisp_error **)) {
  klisp_type *out = NULL;
  klisp_error *error = NULL;
  expect_ok(make(&out, &error), &error, "klisp_type_new_*");
  return out;
}

static void add_command(klisp_dialect_builder *builder, const char *name,
                        const klisp_type *const *params, size_t len, const klisp_type *ret) {
  klisp_error *error = NULL;
  expect_ok(klisp_dialect_builder_add_command(builder, name, strlen(name), params, len, ret,
                                              &error),
            &error, name);
}

static klisp_dialect *host_dialect(void) {
  klisp_dialect_builder *builder = NULL;
  klisp_dialect *dialect = NULL;
  klisp_error *error = NULL;
  klisp_type *int_type = scalar_type(klisp_type_new_int);
  klisp_type *text_type = scalar_type(klisp_type_new_text);
  klisp_type *bool_type = scalar_type(klisp_type_new_bool);
  const klisp_type *text_param[1];
  const klisp_type *int_param[1];
  const klisp_type *int_int_params[2];
  const klisp_type *int_text_params[2];
  text_param[0] = text_type;
  int_param[0] = int_type;
  int_int_params[0] = int_type;
  int_int_params[1] = int_type;
  int_text_params[0] = int_type;
  int_text_params[1] = text_type;
  expect_ok(klisp_dialect_builder_new(&builder, &error), &error, "klisp_dialect_builder_new");
  expect_ok(klisp_dialect_builder_add_standard_prelude(builder, &error), &error,
            "klisp_dialect_builder_add_standard_prelude");
  expect_ok(klisp_dialect_builder_set_loader(builder, load_include, NULL, NULL, &error), &error,
            "klisp_dialect_builder_set_loader");
  add_command(builder, "fetch_profile", text_param, 1, text_type);
  add_command(builder, "fetch_risk_band", int_param, 1, text_type);
  add_command(builder, "charge_card", int_int_params, 2, int_type);
  add_command(builder, "record_audit", int_text_params, 2, bool_type);
  expect_ok(klisp_dialect_build(builder, &dialect, &error), &error, "klisp_dialect_build");
  klisp_dialect_builder_free(builder);
  klisp_type_free(int_type);
  klisp_type_free(text_type);
  klisp_type_free(bool_type);
  return dialect;
}

static klisp_module *compile_host_module(void) {
  klisp_dialect *dialect = host_dialect();
  klisp_module *module = NULL;
  klisp_error *error = NULL;
  static const char name[] = "checkout_engine";
  expect_ok(klisp_declare_module(dialect, name, sizeof name - 1, HOST_MODULE_SOURCE,
                                 sizeof HOST_MODULE_SOURCE - 1, &module, &error),
            &error, "klisp_declare_module checkout_engine");
  klisp_dialect_free(dialect);
  return module;
}

static klisp_compiled_fn *module_fn(const klisp_module *module, const char *name) {
  klisp_compiled_fn *function = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_module_get_function_by_name(module, name, strlen(name), &function, &error),
            &error, name);
  return function;
}

static void print_signature(const klisp_module *module, size_t index) {
  const char *name = NULL;
  size_t name_len = 0;
  const char *text = NULL;
  size_t text_len = 0;
  klisp_compiled_fn *function = NULL;
  klisp_signature *signature = NULL;
  klisp_string *rendered = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_module_get_function_name(module, index, &name, &name_len, &error), &error,
            "klisp_module_get_function_name");
  expect_ok(klisp_module_get_function(module, index, &function, &error), &error,
            "klisp_module_get_function");
  expect_ok(klisp_compiled_fn_get_signature(function, &signature, &error), &error,
            "klisp_compiled_fn_get_signature");
  expect_ok(klisp_signature_to_text(signature, &rendered, &error), &error,
            "klisp_signature_to_text");
  text = string_text(rendered, &text_len);
  printf("   - %.*s : %.*s\n", (int)name_len, name, (int)text_len, text);
  klisp_string_free(rendered);
  klisp_signature_free(signature);
  klisp_compiled_fn_free(function);
}

static void print_signatures(const klisp_module *module) {
  const char *name = NULL;
  size_t len = 0;
  size_t count = 0;
  size_t i = 0;
  klisp_error *error = NULL;
  expect_ok(klisp_module_get_name(module, &name, &len, &error), &error, "klisp_module_get_name");
  printf("1. Compiled module `%.*s` with public functions:\n", (int)len, name);
  expect_ok(klisp_module_get_function_count(module, &count, &error), &error,
            "klisp_module_get_function_count");
  for (i = 0; i < count; ++i) {
    print_signature(module, i);
  }
}

static klisp_value *call_fn(const klisp_module *module, const char *name,
                            const klisp_value *const *args, size_t len,
                            const klisp_limits *limits) {
  klisp_compiled_fn *function = module_fn(module, name);
  klisp_value *result = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_compiled_fn_call(function, args, len, limits, &result, NULL, &error), &error,
            name);
  klisp_compiled_fn_free(function);
  return result;
}

struct policy {
  bool approved;
  int64_t net_total;
};

static struct policy evaluate_order_policy(const klisp_module *module, int64_t amount, bool vip,
                                           uint64_t fuel, size_t mem_limit) {
  struct policy policy = {false, 0};
  struct byte_budget budget = {0, 0};
  klisp_value *amount_value = int_value(amount);
  klisp_value *vip_value = bool_value(vip);
  const klisp_value *args[2];
  klisp_limits *limits = NULL;
  klisp_value *approved = NULL;
  klisp_value *net = NULL;
  klisp_error *error = NULL;
  budget.limit = mem_limit;
  args[0] = amount_value;
  args[1] = vip_value;
  expect_ok(klisp_limits_new(&limits, &error), &error, "klisp_limits_new");
  expect_ok(klisp_limits_set_fuel(limits, fuel, &error), &error, "klisp_limits_set_fuel");
  expect_ok(klisp_limits_set_budget(limits, byte_budget_charge, byte_budget_release, &budget,
                                    &error),
            &error, "klisp_limits_set_budget");
  approved = call_fn(module, "approve_order", args, 2, limits);
  net = call_fn(module, "compute_net_total", args, 2, limits);
  expect_ok(klisp_value_get_bool(approved, &policy.approved, &error), &error, "approved");
  expect_ok(klisp_value_get_int(net, &policy.net_total, &error), &error, "net_total");
  klisp_value_free(approved);
  klisp_value_free(net);
  klisp_limits_free(limits);
  klisp_value_free(amount_value);
  klisp_value_free(vip_value);
  return policy;
}

static void print_edn(const klisp_value *value) {
  klisp_string *edn = NULL;
  klisp_error *error = NULL;
  const char *text = NULL;
  size_t len = 0;
  expect_ok(klisp_value_to_edn(value, &edn, &error), &error, "klisp_value_to_edn");
  text = string_text(edn, &len);
  printf(" %.*s", (int)len, text);
  klisp_string_free(edn);
}

static void print_batch_command(const klisp_batch_step_outcome *outcome, size_t command) {
  size_t index = 0;
  const char *name = NULL;
  size_t name_len = 0;
  size_t count = 0;
  size_t i = 0;
  klisp_error *error = NULL;
  expect_ok(klisp_batch_step_outcome_get_command_index(outcome, command, &index, &error), &error,
            "klisp_batch_step_outcome_get_command_index");
  expect_ok(klisp_batch_step_outcome_get_command_name(outcome, command, &name, &name_len, &error),
            &error, "klisp_batch_step_outcome_get_command_name");
  expect_ok(klisp_batch_step_outcome_get_command_arg_count(outcome, command, &count, &error),
            &error, "klisp_batch_step_outcome_get_command_arg_count");
  printf("   - step %zu: (%.*s", index, (int)name_len, name);
  for (i = 0; i < count; ++i) {
    klisp_value *arg = NULL;
    expect_ok(klisp_batch_step_outcome_get_command_arg(outcome, command, i, &arg, &error), &error,
              "klisp_batch_step_outcome_get_command_arg");
    print_edn(arg);
    klisp_value_free(arg);
  }
  printf(")\n");
}

static void print_enrichment_batch(const klisp_compiled_fn *action, const char *user_id,
                                   int64_t order_id) {
  klisp_value *user_value = text_value(user_id);
  klisp_value *order_value = int_value(order_id);
  const klisp_value *args[2];
  klisp_journal *journal = NULL;
  klisp_batch_step_outcome *outcome = NULL;
  klisp_error *error = NULL;
  size_t count = 0;
  size_t i = 0;
  args[0] = user_value;
  args[1] = order_value;
  expect_ok(klisp_journal_new(&journal, &error), &error, "klisp_journal_new");
  expect_ok(klisp_compiled_fn_step_batch(action, args, 2, journal, NULL, 0, &outcome, NULL, &error),
            &error, "klisp_compiled_fn_step_batch");
  printf("3. Frontier command batch for `enrich_order`:\n");
  if (klisp_batch_step_outcome_get_kind(outcome) == KLISP_STEP_KIND_COMMANDS) {
    expect_ok(klisp_batch_step_outcome_get_command_count(outcome, &count, &error), &error,
              "klisp_batch_step_outcome_get_command_count");
    for (i = 0; i < count; ++i) {
      print_batch_command(outcome, i);
    }
  }
  klisp_batch_step_outcome_free(outcome);
  klisp_journal_free(journal);
  klisp_value_free(user_value);
  klisp_value_free(order_value);
}

struct durable_outbox {
  klisp_string *artifact_text;
  klisp_string *journal_text;
  klisp_string *cache_text;
  char pending_command[64];
  uint64_t fuel_spent;
};

static void save_pending_command(const klisp_step_outcome *outcome,
                                 struct durable_outbox *outbox) {
  const char *name = NULL;
  size_t len = 0;
  klisp_error *error = NULL;
  if (klisp_step_outcome_get_kind(outcome) != KLISP_STEP_KIND_COMMAND) {
    die("expected suspended command");
  }
  expect_ok(klisp_step_outcome_get_command_name(outcome, &name, &len, &error), &error,
            "klisp_step_outcome_get_command_name");
  if (len >= sizeof outbox->pending_command) {
    die("pending command name too long");
  }
  memcpy(outbox->pending_command, name, len);
  outbox->pending_command[len] = '\0';
}

static void start_checkout_until_first_command(const klisp_compiled_fn *action, int64_t order_id,
                                               int64_t amount, struct durable_outbox *outbox) {
  klisp_value *order_value = int_value(order_id);
  klisp_value *amount_value = int_value(amount);
  const klisp_value *args[2];
  klisp_journal *journal = NULL;
  klisp_io_cache *cache = NULL;
  klisp_step_outcome *outcome = NULL;
  klisp_error *error = NULL;
  args[0] = order_value;
  args[1] = amount_value;
  expect_ok(klisp_journal_new(&journal, &error), &error, "klisp_journal_new");
  expect_ok(klisp_io_cache_new(&cache, &error), &error, "klisp_io_cache_new");
  expect_ok(klisp_compiled_fn_step_cached(action, args, 2, journal, cache, NULL, 0, &outcome,
                                          &outbox->fuel_spent, &error),
            &error, "klisp_compiled_fn_step_cached process_checkout");
  save_pending_command(outcome, outbox);
  expect_ok(klisp_compiled_fn_to_artifact_text(action, &outbox->artifact_text, &error), &error,
            "klisp_compiled_fn_to_artifact_text");
  expect_ok(klisp_journal_to_text(journal, &outbox->journal_text, &error), &error,
            "klisp_journal_to_text");
  expect_ok(klisp_io_cache_to_text(cache, &outbox->cache_text, &error), &error,
            "klisp_io_cache_to_text");
  klisp_step_outcome_free(outcome);
  klisp_io_cache_free(cache);
  klisp_journal_free(journal);
  klisp_value_free(order_value);
  klisp_value_free(amount_value);
}

static void print_suspension(const struct durable_outbox *outbox) {
  size_t artifact_len = 0;
  size_t cache_len = 0;
  string_text(outbox->artifact_text, &artifact_len);
  string_text(outbox->cache_text, &cache_len);
  printf("4. Suspended `process_checkout` at `%s` (artifact=%zuB, cache=%zuB)\n",
         outbox->pending_command, artifact_len, cache_len);
}

static void free_outbox(struct durable_outbox *outbox) {
  klisp_string_free(outbox->artifact_text);
  klisp_string_free(outbox->journal_text);
  klisp_string_free(outbox->cache_text);
}

static void push_command(klisp_journal *journal, const klisp_step_outcome *outcome,
                         const klisp_value *result) {
  const char *name = NULL;
  size_t name_len = 0;
  size_t count = 0;
  size_t i = 0;
  klisp_value **args = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_step_outcome_get_command_name(outcome, &name, &name_len, &error), &error,
            "klisp_step_outcome_get_command_name");
  expect_ok(klisp_step_outcome_get_command_arg_count(outcome, &count, &error), &error,
            "klisp_step_outcome_get_command_arg_count");
  args = calloc(count + 1, sizeof *args);
  if (args == NULL) {
    die("out of memory");
  }
  for (i = 0; i < count; ++i) {
    expect_ok(klisp_step_outcome_get_command_arg(outcome, i, &args[i], &error), &error,
              "klisp_step_outcome_get_command_arg");
  }
  expect_ok(klisp_journal_push(journal, name, name_len, (const klisp_value *const *)args, count,
                               result, &error),
            &error, "klisp_journal_push");
  for (i = 0; i < count; ++i) {
    klisp_value_free(args[i]);
  }
  free(args);
}

static void advance_to_audit(const klisp_compiled_fn *restored, const klisp_value *const *args,
                             klisp_journal *journal, klisp_io_cache *cache, uint64_t *spent,
                             bool audit_ack) {
  klisp_step_outcome *outcome = NULL;
  uint64_t used = 0;
  const char *name = NULL;
  size_t len = 0;
  klisp_value *ack = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_compiled_fn_step_cached(restored, args, 2, journal, cache, NULL, *spent,
                                          &outcome, &used, &error),
            &error, "klisp_compiled_fn_step_cached after charge_card");
  *spent += used;
  if (klisp_step_outcome_get_kind(outcome) != KLISP_STEP_KIND_COMMAND ||
      klisp_step_outcome_get_command_name(outcome, &name, &len, NULL) != KLISP_STATUS_OK ||
      !text_equals(name, len, "record_audit")) {
    die("expected record_audit command after charge_card");
  }
  ack = bool_value(audit_ack);
  push_command(journal, outcome, ack);
  klisp_value_free(ack);
  klisp_step_outcome_free(outcome);
}

struct charge_response {
  bool ok;
  int64_t tx_id;
  const char *reason;
};

static void push_charge(klisp_journal *journal, const klisp_value *const *args,
                        struct charge_response charge) {
  static const char command[] = "charge_card";
  klisp_error *error = NULL;
  if (charge.ok) {
    klisp_value *tx_id = int_value(charge.tx_id);
    expect_ok(klisp_journal_push(journal, command, sizeof command - 1, args, 2, tx_id, &error),
              &error, "klisp_journal_push charge_card");
    klisp_value_free(tx_id);
  } else {
    expect_ok(klisp_journal_push_error(journal, command, sizeof command - 1, args, 2,
                                       charge.reason, strlen(charge.reason), &error),
              &error, "klisp_journal_push_error charge_card");
  }
}

static klisp_value *finish_checkout(const klisp_compiled_fn *restored,
                                    const klisp_value *const *args, klisp_journal *journal,
                                    klisp_io_cache *cache, uint64_t spent) {
  klisp_step_outcome *outcome = NULL;
  klisp_value *status = NULL;
  klisp_error *error = NULL;
  expect_ok(klisp_compiled_fn_step_cached(restored, args, 2, journal, cache, NULL, spent,
                                          &outcome, NULL, &error),
            &error, "klisp_compiled_fn_step_cached after record_audit");
  if (klisp_step_outcome_get_kind(outcome) != KLISP_STEP_KIND_DONE) {
    die("expected final text status");
  }
  expect_ok(klisp_step_outcome_get_value(outcome, &status, &error), &error,
            "klisp_step_outcome_get_value");
  if (klisp_value_get_kind(status) != KLISP_VALUE_KIND_TEXT) {
    die("expected final text status");
  }
  klisp_step_outcome_free(outcome);
  return status;
}

static klisp_value *resume_checkout_from_outbox(const struct durable_outbox *outbox,
                                                int64_t order_id, int64_t amount,
                                                struct charge_response charge, bool audit_ack) {
  const char *text = NULL;
  size_t len = 0;
  klisp_compiled_fn *restored = NULL;
  klisp_journal *journal = NULL;
  klisp_io_cache *cache = NULL;
  klisp_value *order_value = int_value(order_id);
  klisp_value *amount_value = int_value(amount);
  const klisp_value *args[2];
  uint64_t spent = outbox->fuel_spent;
  klisp_value *status = NULL;
  klisp_error *error = NULL;
  args[0] = order_value;
  args[1] = amount_value;
  text = string_text(outbox->artifact_text, &len);
  expect_ok(klisp_compiled_fn_from_artifact_text(text, len, &restored, &error), &error,
            "klisp_compiled_fn_from_artifact_text");
  text = string_text(outbox->journal_text, &len);
  expect_ok(klisp_journal_from_text(text, len, &journal, &error), &error,
            "klisp_journal_from_text");
  text = string_text(outbox->cache_text, &len);
  expect_ok(klisp_io_cache_from_text(text, len, &cache, &error), &error,
            "klisp_io_cache_from_text");
  push_charge(journal, args, charge);
  advance_to_audit(restored, args, journal, cache, &spent, audit_ack);
  status = finish_checkout(restored, args, journal, cache, spent);
  klisp_io_cache_free(cache);
  klisp_journal_free(journal);
  klisp_compiled_fn_free(restored);
  klisp_value_free(order_value);
  klisp_value_free(amount_value);
  return status;
}

static void print_status(const char *line, klisp_value *status) {
  const char *text = NULL;
  size_t len = 0;
  klisp_error *error = NULL;
  expect_ok(klisp_value_get_text(status, &text, &len, &error), &error, "klisp_value_get_text");
  printf("%s -> %.*s\n", line, (int)len, text);
  klisp_value_free(status);
}

static void report_bad_source(void) {
  static const char name[] = "broken_engine";
  klisp_dialect *dialect = host_dialect();
  klisp_module *module = NULL;
  klisp_error *error = NULL;
  const char *message = NULL;
  size_t len = 0;
  bool has_position = false;
  uint32_t line = 0;
  uint32_t column = 0;
  klisp_status status = klisp_declare_module(dialect, name, sizeof name - 1, BAD_MODULE_SOURCE,
                                             sizeof BAD_MODULE_SOURCE - 1, &module, &error);
  if (status != KLISP_STATUS_DIAGNOSTIC ||
      klisp_error_get_kind(error) != KLISP_ERROR_KIND_DIAGNOSTIC) {
    die("expected a diagnostic for the bad source");
  }
  expect_ok(klisp_error_get_message(error, &message, &len), &error, "klisp_error_get_message");
  expect_ok(klisp_error_get_position(error, &has_position, &line, &column), &error,
            "klisp_error_get_position");
  if (!has_position) {
    die("expected the diagnostic to carry a position");
  }
  printf("7. Rejected bad source of `broken_engine`: %.*s (line %" PRIu32 ", column %" PRIu32
         ")\n",
         (int)len, message, line, column);
  klisp_error_free(error);
  klisp_dialect_free(dialect);
}

static void run_demo(void) {
  klisp_module *module = compile_host_module();
  struct policy policy;
  klisp_compiled_fn *enrich = NULL;
  klisp_compiled_fn *checkout = NULL;
  struct durable_outbox outbox = {NULL, NULL, NULL, {0}, 0};
  struct charge_response paid = {true, 9001, NULL};
  struct charge_response declined = {false, 0, "card_declined"};
  print_signatures(module);

  policy = evaluate_order_policy(module, 200, true, 50000, 8192);
  printf("2. Policy check for (amount=200, vip=true): approved=%s, net_total=%" PRId64 "\n",
         policy.approved ? "true" : "false", policy.net_total);

  enrich = module_fn(module, "enrich_order");
  print_enrichment_batch(enrich, "usr-42", 1001);

  checkout = module_fn(module, "process_checkout");
  start_checkout_until_first_command(checkout, 1001, policy.net_total, &outbox);
  print_suspension(&outbox);

  print_status("5. Resumed from serialized outbox (payment succeeded)",
               resume_checkout_from_outbox(&outbox, 1001, policy.net_total, paid, true));
  print_status("6. Resumed from serialized outbox (payment failed, caught by recover)",
               resume_checkout_from_outbox(&outbox, 1001, policy.net_total, declined, true));

  report_bad_source();
  free_outbox(&outbox);
  klisp_compiled_fn_free(checkout);
  klisp_compiled_fn_free(enrich);
  klisp_module_free(module);
}

int main(void) {
  if (klisp_abi_version() != KLISP_ABI_VERSION) {
    die("klisp.h and the linked klisp-capi disagree on the ABI version");
  }
  run_demo();
  return EXIT_SUCCESS;
}

#else

int main(void) {
  fputs("host_app needs klisp-capi built with io, macros, modules and include\n", stderr);
  return EXIT_FAILURE;
}

#endif
