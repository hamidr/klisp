/* klisp C++17 wrapper over klisp.h. See docs/architecture/ADR-031-c-abi-and-cpp-wrapper-for-non-rust-hosts.md. */
#ifndef KLISP_HPP
#define KLISP_HPP

#include "klisp.h"

#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <variant>
#include <vector>

#ifndef KLISP_HPP_EXCEPTIONS
#if defined(__cpp_exceptions)
#define KLISP_HPP_EXCEPTIONS 1
#else
#define KLISP_HPP_EXCEPTIONS 0
#endif
#endif

#if KLISP_HPP_EXCEPTIONS
#include <exception>
#endif

/// The klisp C++ wrapper: RAII handles over the C ABI with Rust's type names.
///
/// Every fallible call returns `klisp::result<T>`, modeled on `std::expected`.
/// Nothing here throws: reading the value of a failed result, or the error of a
/// successful one, breaks a precondition and aborts the process with a message.
/// Host callbacks are `std::function`s; with exceptions enabled, an exception a
/// callback throws is caught before it reaches C and becomes an error status
/// (see each setter). Built with `-fno-exceptions`, no `try` is compiled.
///
/// A `std::string_view` an accessor returns borrows from the wrapper object it
/// came from and is valid only while that object lives: a copy of the wrapper
/// does not keep it alive, and a view taken from a temporary dies at the end
/// of the full expression.
namespace klisp {

/// `KLISP_ABI_VERSION` of the header this code was compiled against.
inline constexpr std::uint32_t header_abi_version = KLISP_ABI_VERSION;

/// The ABI version of the linked library.
inline std::uint32_t abi_version() noexcept { return klisp_abi_version(); }

/// Whether the linked library speaks this header's ABI.
inline bool abi_matches() noexcept { return abi_version() == header_abi_version; }

/// The Cargo features of the linked library, a bitwise OR of `KLISP_FEATURE_BIT_*`.
inline std::uint32_t features() noexcept { return klisp_features(); }

/// What an `Error` reports; equal to the C status of the failing call.
enum class ErrorKind : std::int32_t {
  None = KLISP_ERROR_KIND_NONE,
  InvalidArgument = KLISP_ERROR_KIND_INVALID_ARGUMENT,
  Panic = KLISP_ERROR_KIND_PANIC,
  Diagnostic = KLISP_ERROR_KIND_DIAGNOSTIC,
  Call = KLISP_ERROR_KIND_CALL,
  Artifact = KLISP_ERROR_KIND_ARTIFACT,
  Journal = KLISP_ERROR_KIND_JOURNAL,
  ValueText = KLISP_ERROR_KIND_VALUE_TEXT,
  Link = KLISP_ERROR_KIND_LINK,
};

/// The variant of a runtime call failure (`klisp::CallError` in Rust).
enum class CallError : std::int32_t {
  None = KLISP_CALL_ERROR_NONE,
  Arity = KLISP_CALL_ERROR_ARITY,
  ArgType = KLISP_CALL_ERROR_ARG_TYPE,
  Fuel = KLISP_CALL_ERROR_FUEL,
  Cancelled = KLISP_CALL_ERROR_CANCELLED,
  Memory = KLISP_CALL_ERROR_MEMORY,
  Failed = KLISP_CALL_ERROR_FAILED,
  Steps = KLISP_CALL_ERROR_STEPS,
  ResultType = KLISP_CALL_ERROR_RESULT_TYPE,
  Journal = KLISP_CALL_ERROR_JOURNAL,
  Body = KLISP_CALL_ERROR_BODY,
  Unknown = KLISP_CALL_ERROR_UNKNOWN,
};

/// Which variant of klisp's `Value` a `Value` holds.
enum class ValueKind : std::int32_t {
  Invalid = KLISP_VALUE_KIND_INVALID,
  Int = KLISP_VALUE_KIND_INT,
  Float = KLISP_VALUE_KIND_FLOAT,
  Bool = KLISP_VALUE_KIND_BOOL,
  Text = KLISP_VALUE_KIND_TEXT,
  Char = KLISP_VALUE_KIND_CHAR,
  Unit = KLISP_VALUE_KIND_UNIT,
  List = KLISP_VALUE_KIND_LIST,
  Tuple = KLISP_VALUE_KIND_TUPLE,
  Map = KLISP_VALUE_KIND_MAP,
  Set = KLISP_VALUE_KIND_SET,
  Record = KLISP_VALUE_KIND_RECORD,
  Option = KLISP_VALUE_KIND_OPTION,
  Variant = KLISP_VALUE_KIND_VARIANT,
  Pipe = KLISP_VALUE_KIND_PIPE,
  Opaque = KLISP_VALUE_KIND_OPAQUE,
  Bytes = KLISP_VALUE_KIND_BYTES,
  Dyn = KLISP_VALUE_KIND_DYN,
  Result = KLISP_VALUE_KIND_RESULT,
  Unknown = KLISP_VALUE_KIND_UNKNOWN,
};

/// Which shape of klisp type a `Type` describes.
enum class TypeKind : std::int32_t {
  Invalid = KLISP_TYPE_KIND_INVALID,
  Int = KLISP_TYPE_KIND_INT,
  Float = KLISP_TYPE_KIND_FLOAT,
  Bool = KLISP_TYPE_KIND_BOOL,
  Text = KLISP_TYPE_KIND_TEXT,
  Unit = KLISP_TYPE_KIND_UNIT,
  Option = KLISP_TYPE_KIND_OPTION,
  List = KLISP_TYPE_KIND_LIST,
  Tuple = KLISP_TYPE_KIND_TUPLE,
  Map = KLISP_TYPE_KIND_MAP,
  Set = KLISP_TYPE_KIND_SET,
  Record = KLISP_TYPE_KIND_RECORD,
  OpenRecord = KLISP_TYPE_KIND_OPEN_RECORD,
  Enum = KLISP_TYPE_KIND_ENUM,
  Any = KLISP_TYPE_KIND_ANY,
  Pipe = KLISP_TYPE_KIND_PIPE,
  Opaque = KLISP_TYPE_KIND_OPAQUE,
  ScriptOpaque = KLISP_TYPE_KIND_SCRIPT_OPAQUE,
  Bytes = KLISP_TYPE_KIND_BYTES,
  Dyn = KLISP_TYPE_KIND_DYN,
  Result = KLISP_TYPE_KIND_RESULT,
  Unknown = KLISP_TYPE_KIND_UNKNOWN,
};

/// The kind of a map key or set element.
enum class KeyKind : std::int32_t {
  Invalid = KLISP_KEY_KIND_INVALID,
  Int = KLISP_KEY_KIND_INT,
  Bool = KLISP_KEY_KIND_BOOL,
  Text = KLISP_KEY_KIND_TEXT,
  Opaque = KLISP_KEY_KIND_OPAQUE,
  ScriptOpaque = KLISP_KEY_KIND_SCRIPT_OPAQUE,
  Enum = KLISP_KEY_KIND_ENUM,
  Bytes = KLISP_KEY_KIND_BYTES,
};

namespace detail {

[[noreturn]] inline void precondition_failed(const char *what) noexcept {
  std::fprintf(stderr, "klisp.hpp: precondition violated: %s\n", what);
  std::abort();
}

/// Owns one C handle released with `Free`; move-only. `Free(NULL)` must be a no-op.
template <class Raw, void (*Free)(Raw *)>
class unique_handle {
 public:
  using raw_type = Raw;

  unique_handle() noexcept = default;
  explicit unique_handle(Raw *owned) noexcept : raw_(owned) {}
  unique_handle(const unique_handle &) = delete;
  unique_handle &operator=(const unique_handle &) = delete;
  unique_handle(unique_handle &&other) noexcept : raw_(other.release()) {}
  unique_handle &operator=(unique_handle &&other) noexcept {
    if (this != &other) {
      reset(other.release());
    }
    return *this;
  }
  ~unique_handle() { Free(raw_); }

  Raw *get() const noexcept { return raw_; }
  Raw *release() noexcept { return std::exchange(raw_, nullptr); }
  void reset(Raw *owned = nullptr) noexcept { Free(std::exchange(raw_, owned)); }

 private:
  Raw *raw_ = nullptr;
};

/// A reference-counted C handle: copying adds a reference through `Clone`.
template <class Raw, void (*Free)(Raw *), Raw *(*Clone)(const Raw *)>
class shared_handle : public unique_handle<Raw, Free> {
 public:
  shared_handle() noexcept = default;
  explicit shared_handle(Raw *owned) noexcept : unique_handle<Raw, Free>(owned) {}
  shared_handle(const shared_handle &other) noexcept
      : unique_handle<Raw, Free>(Clone(other.get())) {}
  shared_handle &operator=(const shared_handle &other) noexcept {
    if (this != &other) {
      this->reset(Clone(other.get()));
    }
    return *this;
  }
  shared_handle(shared_handle &&) noexcept = default;
  shared_handle &operator=(shared_handle &&) noexcept = default;
  ~shared_handle() = default;
};

/// Base of every wrapper class: holds the handle and exposes it to C code.
template <class Derived, class Handle>
class handle_owner {
 public:
  using raw_type = typename Handle::raw_type;

  /// Wraps a handle the caller owns; the wrapper frees it.
  static Derived adopt(raw_type *owned) noexcept {
    Derived wrapper;
    static_cast<handle_owner &>(wrapper).handle_.reset(owned);
    return wrapper;
  }

  /// The C handle, still owned by this wrapper; null when empty or moved from.
  raw_type *raw() const noexcept { return handle_.get(); }

  /// False for a default-constructed or moved-from wrapper. Calls through an
  /// empty wrapper fail with `ErrorKind::InvalidArgument`.
  bool valid() const noexcept { return handle_.get() != nullptr; }

 protected:
  /// Gives up ownership of the C handle; the caller frees it. Protected so a
  /// wrapper whose handle points into state it owns cannot be bypassed by
  /// naming this base; the others re-export it with `using`.
  raw_type *release() noexcept { return handle_.release(); }

  Handle handle_;
};

template <class T>
struct is_unexpected;

}

/// The error alternative of a `result`, as `std::unexpected`.
template <class E>
class unexpected {
 public:
  explicit unexpected(E error) noexcept(std::is_nothrow_move_constructible_v<E>)
      : error_(std::move(error)) {}

  E &error() & noexcept { return error_; }
  const E &error() const & noexcept { return error_; }
  E &&error() && noexcept { return std::move(error_); }

 private:
  E error_;
};

template <class E>
unexpected(E) -> unexpected<E>;

namespace detail {

template <class T>
struct is_unexpected : std::false_type {};

template <class E>
struct is_unexpected<unexpected<E>> : std::true_type {};

}

class Error;

/// A value of type `T` or an error of type `E`, modeled on C++23 `std::expected`.
///
/// `value()`, `operator*` and `operator->` require `has_value()`, and `error()`
/// requires `!has_value()`; a broken precondition aborts the process. None of
/// them throws.
template <class T, class E = Error>
class [[nodiscard]] result {
  template <class U, bool Implicit>
  using enable_value = std::enable_if_t<
      std::is_constructible_v<T, U &&> && std::is_convertible_v<U &&, T> == Implicit &&
          !detail::is_unexpected<std::remove_cv_t<std::remove_reference_t<U>>>::value &&
          !std::is_same_v<std::remove_cv_t<std::remove_reference_t<U>>, result>,
      int>;

 public:
  /// Holds `value`; implicit exactly when `U` converts implicitly to `T`.
  template <class U = T, enable_value<U, true> = 0>
  result(U &&value) : storage_(std::in_place_index<0>, std::forward<U>(value)) {}

  template <class U = T, enable_value<U, false> = 0>
  explicit result(U &&value) : storage_(std::in_place_index<0>, std::forward<U>(value)) {}

  template <class G>
  result(unexpected<G> error) : storage_(std::in_place_index<1>, std::move(error).error()) {}

  bool has_value() const noexcept { return storage_.index() == 0; }
  explicit operator bool() const noexcept { return has_value(); }

  T &value() & { return *value_ptr(); }
  const T &value() const & { return *value_ptr(); }
  T &&value() && { return std::move(*value_ptr()); }

  T &operator*() & { return *value_ptr(); }
  const T &operator*() const & { return *value_ptr(); }
  T &&operator*() && { return std::move(*value_ptr()); }
  T *operator->() { return value_ptr(); }
  const T *operator->() const { return value_ptr(); }

  E &error() & { return *error_ptr(); }
  const E &error() const & { return *error_ptr(); }
  E &&error() && { return std::move(*error_ptr()); }

  /// The value, or `fallback` converted to `T` when this holds an error.
  template <class U>
  T value_or(U &&fallback) const & {
    return has_value() ? value() : static_cast<T>(std::forward<U>(fallback));
  }

  template <class U>
  T value_or(U &&fallback) && {
    return has_value() ? std::move(*this).value() : static_cast<T>(std::forward<U>(fallback));
  }

 private:
  T *value_ptr() const {
    if (!has_value()) {
      detail::precondition_failed("klisp::result::value() on an error");
    }
    return const_cast<T *>(std::get_if<0>(&storage_));
  }

  E *error_ptr() const {
    if (has_value()) {
      detail::precondition_failed("klisp::result::error() on a value");
    }
    return const_cast<E *>(std::get_if<1>(&storage_));
  }

  std::variant<T, E> storage_;
};

/// Success with no value, or an error of type `E`.
template <class E>
class [[nodiscard]] result<void, E> {
 public:
  result() noexcept = default;

  template <class G>
  result(unexpected<G> error) : error_(std::move(error).error()) {}

  bool has_value() const noexcept { return !error_.has_value(); }
  explicit operator bool() const noexcept { return has_value(); }

  void value() const {
    if (!has_value()) {
      detail::precondition_failed("klisp::result<void>::value() on an error");
    }
  }

  E &error() & { return *error_ptr(); }
  const E &error() const & { return *error_ptr(); }
  E &&error() && { return std::move(*error_ptr()); }

 private:
  E *error_ptr() const {
    if (has_value()) {
      detail::precondition_failed("klisp::result::error() on a value");
    }
    return const_cast<E *>(&*error_);
  }

  std::optional<E> error_;
};

/// A 1-based source position.
struct Position {
  std::uint32_t line = 0;
  std::uint32_t column = 0;
};

class Value;
class Func;
class Pipe;
class PipeTerminal;

/// An error a klisp call reported (`klisp_error`): kind, message, position,
/// source attribution, call error variant and the value passed to `fail`.
/// Owns its C handle; move-only. Views it returns are valid only while this
/// object lives.
class Error {
 public:
  /// Takes ownership of `owned` (may be null) for a call that returned `status`.
  Error(klisp_status status, klisp_error *owned) noexcept : status_(status), handle_(owned) {}

  /// The error's kind; without a handle, the status it was made with.
  ErrorKind kind() const noexcept {
    return static_cast<ErrorKind>(handle_.get() != nullptr ? klisp_error_get_kind(handle_.get())
                                                           : status_);
  }

  /// The call error variant, or `CallError::None` unless `kind()` is `Call`.
  CallError call_error() const noexcept {
    return static_cast<CallError>(klisp_error_get_call_error(handle_.get()));
  }

  /// The UTF-8 message; empty without a handle.
  std::string_view message() const noexcept {
    const char *text = nullptr;
    std::size_t len = 0;
    if (klisp_error_get_message(handle_.get(), &text, &len) != KLISP_STATUS_OK ||
        text == nullptr) {
      return {};
    }
    return {text, len};
  }

  /// Where in the source the error is, when known.
  std::optional<Position> position() const noexcept {
    bool has_position = false;
    Position position;
    if (klisp_error_get_position(handle_.get(), &has_position, &position.line,
                                 &position.column) != KLISP_STATUS_OK ||
        !has_position) {
      return std::nullopt;
    }
    return position;
  }

  /// The source the error is attributed to, such as a helper or include name.
  std::optional<std::string_view> source() const noexcept {
    const char *text = nullptr;
    std::size_t len = 0;
    if (klisp_error_get_source(handle_.get(), &text, &len) != KLISP_STATUS_OK ||
        text == nullptr) {
      return std::nullopt;
    }
    return std::string_view(text, len);
  }

  /// The value a program passed to `fail`, for `CallError::Failed`.
  std::optional<Value> failed_value() const;

  klisp_error *raw() const noexcept { return handle_.get(); }
  klisp_error *release() noexcept { return handle_.release(); }

 private:
  klisp_status status_;
  detail::unique_handle<klisp_error, klisp_error_free> handle_;
};

namespace detail {

inline unexpected<Error> failure(klisp_status status, klisp_error *error) noexcept {
  return unexpected<Error>(Error(status, error));
}

inline result<void> to_result(klisp_status status, klisp_error *error) noexcept {
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  return {};
}

/// Runs `call(&out, &error)` for a C function that writes a new handle and
/// wraps the handle in `Wrapper`.
template <class Wrapper, class Call>
result<Wrapper> make(Call &&call) {
  typename Wrapper::raw_type *out = nullptr;
  klisp_error *error = nullptr;
  klisp_status status = call(&out, &error);
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  return Wrapper::adopt(out);
}

/// Runs `call(&out, &error)` for a C accessor that writes a plain `T`.
template <class T, class Call>
result<T> read(Call &&call) {
  T out{};
  klisp_error *error = nullptr;
  klisp_status status = call(&out, &error);
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  return out;
}

/// Runs `call(&text, &len, &error)` for a C accessor that lends UTF-8 text.
template <class Call>
result<std::string_view> read_text(Call &&call) {
  const char *text = nullptr;
  std::size_t len = 0;
  klisp_error *error = nullptr;
  klisp_status status = call(&text, &len, &error);
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  return text == nullptr ? std::string_view() : std::string_view(text, len);
}

/// Runs `call(&out, &error)` for a C function that writes a `klisp_string`
/// and copies its text.
template <class Call>
result<std::string> take_string(Call &&call) {
  klisp_string *out = nullptr;
  klisp_error *error = nullptr;
  klisp_status status = call(&out, &error);
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  unique_handle<klisp_string, klisp_string_free> owned(out);
  const char *text = nullptr;
  std::size_t len = 0;
  if (klisp_string_get_text(owned.get(), &text, &len) != KLISP_STATUS_OK || text == nullptr) {
    return std::string();
  }
  return std::string(text, len);
}

/// Runs `call(&out, &error)` for a C function that writes a
/// `klisp_string_list` and copies its texts.
template <class Call>
result<std::vector<std::string>> take_strings(Call &&call) {
  klisp_string_list *out = nullptr;
  klisp_error *error = nullptr;
  klisp_status status = call(&out, &error);
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  unique_handle<klisp_string_list, klisp_string_list_free> owned(out);
  std::size_t count = 0;
  status = klisp_string_list_get_count(owned.get(), &count, &error);
  if (status != KLISP_STATUS_OK) {
    return failure(status, error);
  }
  std::vector<std::string> texts;
  texts.reserve(count);
  for (std::size_t i = 0; i < count; ++i) {
    const char *text = nullptr;
    std::size_t len = 0;
    status = klisp_string_list_get_item(owned.get(), i, &text, &len, &error);
    if (status != KLISP_STATUS_OK) {
      return failure(status, error);
    }
    texts.emplace_back(text, len);
  }
  return texts;
}

/// The C handles of `items`, borrowed for one call.
template <class Wrapper>
std::vector<const typename Wrapper::raw_type *> raws(const std::vector<Wrapper> &items) {
  std::vector<const typename Wrapper::raw_type *> handles;
  handles.reserve(items.size());
  for (const Wrapper &item : items) {
    handles.push_back(item.raw());
  }
  return handles;
}

/// Names and handles of `(name, wrapper)` pairs as the parallel arrays C takes.
template <class Wrapper>
struct named_raws {
  explicit named_raws(const std::vector<std::pair<std::string_view, Wrapper>> &fields) {
    names.reserve(fields.size());
    lens.reserve(fields.size());
    handles.reserve(fields.size());
    for (const auto &field : fields) {
      names.push_back(field.first.data());
      lens.push_back(field.first.size());
      handles.push_back(field.second.raw());
    }
  }

  std::vector<const char *> names;
  std::vector<std::size_t> lens;
  std::vector<const typename Wrapper::raw_type *> handles;
};

/// Texts as the pointer and length arrays C takes.
struct text_arrays {
  explicit text_arrays(const std::vector<std::string_view> &texts) {
    data.reserve(texts.size());
    lens.reserve(texts.size());
    for (std::string_view text : texts) {
      data.push_back(text.data());
      lens.push_back(text.size());
    }
  }

  std::vector<const char *> data;
  std::vector<std::size_t> lens;
};

/// Runs `body`; with exceptions enabled, an exception it throws becomes
/// `recover(message)` instead of leaving the callback.
template <class Body, class Recover>
auto guarded(Body &&body, Recover &&recover) noexcept -> decltype(body()) {
#if KLISP_HPP_EXCEPTIONS
  try {
    return body();
  } catch (const std::exception &caught) {
    return recover(caught.what());
  } catch (...) {
    return recover("callback threw a non-standard exception");
  }
#else
  static_cast<void>(recover);
  return body();
#endif
}

}

/// An immutable klisp value (`klisp_value`). Copying adds a reference; moving
/// leaves the source empty. Views it returns are valid only while this object
/// lives, not while some copy of it does.
class Value
    : public detail::handle_owner<
          Value, detail::shared_handle<klisp_value, klisp_value_free, klisp_value_clone>> {
 public:
  using handle_owner::release;

  Value() noexcept = default;

  static result<Value> integer(std::int64_t value) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_int(value, out, error);
    });
  }

  /// A finite float; NaN and infinities are refused.
  static result<Value> floating(double value) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_float(value, out, error);
    });
  }

  static result<Value> boolean(bool value) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_bool(value, out, error);
    });
  }

  /// UTF-8 text, copied; invalid UTF-8 is refused.
  static result<Value> text(std::string_view text) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_text(text.data(), text.size(), out, error);
    });
  }

  /// One Unicode scalar value given as its UTF-8 bytes.
  static result<Value> character(std::string_view utf8) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_char(utf8.data(), utf8.size(), out, error);
    });
  }

  static result<Value> unit() {
    return detail::make<Value>(
        [](klisp_value **out, klisp_error **error) { return klisp_value_new_unit(out, error); });
  }

  static result<Value> none() {
    return detail::make<Value>(
        [](klisp_value **out, klisp_error **error) { return klisp_value_new_none(out, error); });
  }

  static result<Value> some(const Value &inner) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_some(inner.raw(), out, error);
    });
  }

  /// Parses RFC 8259 JSON into a `ValueKind::Dyn` value under default limits.
  static result<Value> dyn_from_json(std::string_view json) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_dyn_from_json(json.data(), json.size(), out, error);
    });
  }

  /// Parses RFC 8259 JSON into a `ValueKind::Dyn` value under custom limits.
  static result<Value> dyn_from_json_with(std::string_view json, std::size_t max_bytes,
                                          std::size_t max_nesting) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_dyn_from_json_with(json.data(), json.size(), max_bytes, max_nesting,
                                                out, error);
    });
  }

  /// Builds `(ok value)`.
  static result<Value> ok(const Value &value) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_ok(value.raw(), out, error);
    });
  }

  /// Builds `(err value)`.
  static result<Value> err(const Value &value) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_err(value.raw(), out, error);
    });
  }

  static result<Value> list(const std::vector<Value> &items) {
    auto handles = detail::raws(items);
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_list(handles.data(), handles.size(), out, error);
    });
  }

  /// Two or more items.
  static result<Value> tuple(const std::vector<Value> &items) {
    auto handles = detail::raws(items);
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_tuple(handles.data(), handles.size(), out, error);
    });
  }

  /// Entries with int, bool, text or char keys; a repeated key is refused.
  static result<Value> map(const std::vector<std::pair<Value, Value>> &entries) {
    std::vector<const klisp_value *> keys;
    std::vector<const klisp_value *> values;
    keys.reserve(entries.size());
    values.reserve(entries.size());
    for (const auto &entry : entries) {
      keys.push_back(entry.first.raw());
      values.push_back(entry.second.raw());
    }
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_map(keys.data(), values.data(), entries.size(), out, error);
    });
  }

  /// Int, bool, text or char items; repeats collapse.
  static result<Value> set(const std::vector<Value> &items) {
    auto handles = detail::raws(items);
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_set(handles.data(), handles.size(), out, error);
    });
  }

  /// Named fields; a repeated name is refused.
  static result<Value> record(const std::vector<std::pair<std::string_view, Value>> &fields) {
    detail::named_raws<Value> arrays(fields);
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_record(arrays.names.data(), arrays.lens.data(),
                                    arrays.handles.data(), fields.size(), out, error);
    });
  }

  /// The payload-free variant `tag` of the enum `enum_name`.
  static result<Value> variant(std::string_view enum_name, std::string_view tag) {
    return variant_of(enum_name, tag, nullptr);
  }

  /// The variant `tag` of the enum `enum_name` carrying `payload`.
  static result<Value> variant(std::string_view enum_name, std::string_view tag,
                               const Value &payload) {
    return variant_of(enum_name, tag, payload.raw());
  }

  /// A borrowed view of a `ValueKind::Bytes` value's raw bytes, valid while
  /// the `Value` lives.
  struct BytesView {
    const std::uint8_t *bytes;
    std::size_t bytes_len;
  };

  /// An immutable raw byte buffer copying `bytes_len` bytes.
  static result<Value> bytes(const std::uint8_t *data, std::size_t len) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_bytes(data, len, out, error);
    });
  }

  /// An immutable raw byte buffer copying `data`.
  static result<Value> bytes(const std::vector<std::uint8_t> &data) {
    return bytes(data.empty() ? nullptr : data.data(), data.size());
  }

  /// A borrowed view of a host opaque value's tag and bytes, valid while the
  /// `Value` lives.
  struct OpaqueView {
    std::string_view tag;
    const std::uint8_t *bytes;
    std::size_t bytes_len;
  };

  /// A host opaque value of nominal type `tag` carrying `bytes_len` raw bytes.
  static result<Value> opaque(std::string_view tag, const std::uint8_t *bytes,
                              std::size_t bytes_len) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_opaque(tag.data(), tag.size(), bytes, bytes_len, out, error);
    });
  }

  /// A host opaque value of nominal type `tag` carrying `bytes`.
  static result<Value> opaque(std::string_view tag, const std::vector<std::uint8_t> &bytes) {
    return opaque(tag, bytes.empty() ? nullptr : bytes.data(), bytes.size());
  }

  /// Reads one value from EDN text no longer than
  /// `KLISP_DEFAULT_MAX_SOURCE_BYTES`, at any nesting depth: walk the value
  /// with an explicit stack, not recursion.
  static result<Value> from_edn(std::string_view text) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_from_edn(text.data(), text.size(), out, error);
    });
  }

  /// Reads one value from EDN text no longer than `max_bytes`, at any
  /// nesting depth.
  static result<Value> from_edn_with(std::string_view text, std::size_t max_bytes) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_from_edn_with(text.data(), text.size(), max_bytes, out, error);
    });
  }

  /// `ValueKind::Invalid` for an empty wrapper.
  ValueKind kind() const noexcept { return static_cast<ValueKind>(klisp_value_get_kind(raw())); }

  /// Estimated heap bytes retained by this value, for host memory budgets.
  result<std::size_t> heap_bytes() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_value_get_heap_bytes(raw(), out, error);
    });
  }

  result<std::string> to_edn() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_value_to_edn(raw(), out, error);
    });
  }

  result<std::int64_t> as_int() const {
    return detail::read<std::int64_t>([&](std::int64_t *out, klisp_error **error) {
      return klisp_value_get_int(raw(), out, error);
    });
  }

  result<double> as_float() const {
    return detail::read<double>(
        [&](double *out, klisp_error **error) { return klisp_value_get_float(raw(), out, error); });
  }

  result<bool> as_bool() const {
    return detail::read<bool>(
        [&](bool *out, klisp_error **error) { return klisp_value_get_bool(raw(), out, error); });
  }

  result<std::string_view> as_text() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_value_get_text(raw(), text, len, error);
    });
  }

  /// The char's UTF-8 bytes.
  result<std::string_view> as_char() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_value_get_char(raw(), text, len, error);
    });
  }

  /// The opaque value's nominal type tag and raw byte payload.
  result<OpaqueView> as_opaque() const {
    const char *tag = nullptr;
    std::size_t tag_len = 0;
    const std::uint8_t *bytes = nullptr;
    std::size_t bytes_len = 0;
    klisp_error *error = nullptr;
    klisp_status status =
        klisp_value_get_opaque(raw(), &tag, &tag_len, &bytes, &bytes_len, &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    return OpaqueView{std::string_view(tag, tag_len), bytes, bytes_len};
  }

  /// Items of a list, tuple or set, entries of a map, or fields of a record.
  result<std::size_t> size() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_value_get_length(raw(), out, error);
    });
  }

  /// Item `index` of a list, tuple or set (sets in klisp's key order).
  result<Value> item(std::size_t index) const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_get_item(raw(), index, out, error);
    });
  }

  /// Key and value of map entry `index`, in key order.
  result<std::pair<Value, Value>> entry(std::size_t index) const {
    klisp_value *key = nullptr;
    klisp_value *value = nullptr;
    klisp_error *error = nullptr;
    klisp_status status = klisp_value_get_entry(raw(), index, &key, &value, &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    return std::make_pair(Value::adopt(key), Value::adopt(value));
  }

  /// Name of record field `index`, in bytewise name order.
  result<std::string_view> field_name(std::size_t index) const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_value_get_field_name(raw(), index, text, len, error);
    });
  }

  result<Value> field(std::string_view name) const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_get_field(raw(), name.data(), name.size(), out, error);
    });
  }

  result<bool> is_some() const {
    return detail::read<bool>(
        [&](bool *out, klisp_error **error) { return klisp_value_get_is_some(raw(), out, error); });
  }

  /// The value inside a `some` option.
  result<Value> some_value() const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_get_some(raw(), out, error);
    });
  }

  /// Renders a `ValueKind::Dyn` value as canonical RFC 8259 JSON.
  result<std::string> dyn_to_json() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_value_dyn_to_json(raw(), out, error);
    });
  }

  /// Whether a `ValueKind::Result` value is `(ok ...)`.
  result<bool> is_ok() const {
    return detail::read<bool>(
        [&](bool *out, klisp_error **error) { return klisp_value_get_is_ok(raw(), out, error); });
  }

  /// The inner value of a `ValueKind::Result` value (`ok` or `err`).
  result<Value> result_payload() const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_get_result_payload(raw(), out, error);
    });
  }

  result<std::string_view> enum_name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_value_get_enum_name(raw(), text, len, error);
    });
  }

  result<std::string_view> tag() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_value_get_tag(raw(), text, len, error);
    });
  }

  result<bool> has_payload() const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_value_get_has_payload(raw(), out, error);
    });
  }

  result<Value> payload() const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_get_payload(raw(), out, error);
    });
  }

  /// Reads the raw bytes of a `ValueKind::Bytes` value.
  result<BytesView> as_bytes() const {
    const std::uint8_t *data = nullptr;
    std::size_t len = 0;
    klisp_error *error = nullptr;
    klisp_status status = klisp_value_get_bytes(raw(), &data, &len, &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    return BytesView{data, len};
  }

  /// Builds a `(pipe T)` value wrapping `pipe`.
  static result<Value> pipe(const Pipe &pipe);

  /// Reads the pipe blueprint of a `ValueKind::Pipe` value.
  result<Pipe> as_pipe() const;

 private:
  static result<Value> variant_of(std::string_view enum_name, std::string_view tag,
                                  const klisp_value *payload) {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_value_new_variant(enum_name.data(), enum_name.size(), tag.data(), tag.size(),
                                     payload, out, error);
    });
  }
};

inline std::optional<Value> Error::failed_value() const {
  klisp_value *value = nullptr;
  if (klisp_error_get_failed_value(handle_.get(), &value) != KLISP_STATUS_OK) {
    return std::nullopt;
  }
  return Value::adopt(value);
}

/// An immutable klisp type (`klisp_type`), for io command signatures and
/// signature inspection. Copying adds a reference. Views it returns are valid
/// only while this object lives.
class Type
    : public detail::handle_owner<
          Type, detail::shared_handle<klisp_type, klisp_type_free, klisp_type_clone>> {
 public:
  using handle_owner::release;

  Type() noexcept = default;

  static ::klisp::result<Type> integer() { return scalar(klisp_type_new_int); }
  static ::klisp::result<Type> floating() { return scalar(klisp_type_new_float); }
  static ::klisp::result<Type> boolean() { return scalar(klisp_type_new_bool); }
  static ::klisp::result<Type> text() { return scalar(klisp_type_new_text); }
  static ::klisp::result<Type> bytes() { return scalar(klisp_type_new_bytes); }
  static ::klisp::result<Type> dyn() { return scalar(klisp_type_new_dyn); }
  static ::klisp::result<Type> unit() { return scalar(klisp_type_new_unit); }

  /// `any`, for io command parameters only.
  static ::klisp::result<Type> any() { return scalar(klisp_type_new_any); }

  /// The any-record `{...}`, for io command parameters only.
  static ::klisp::result<Type> any_record() { return scalar(klisp_type_new_any_record); }

  static ::klisp::result<Type> option(const Type &inner) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_option(inner.raw(), out, error);
    });
  }

  /// Builds `(result ok err)`.
  static ::klisp::result<Type> result(const Type &ok, const Type &err) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_result(ok.raw(), err.raw(), out, error);
    });
  }

  static ::klisp::result<Type> list(const Type &element) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_list(element.raw(), out, error);
    });
  }

  /// Two or more items.
  static ::klisp::result<Type> tuple(const std::vector<Type> &items) {
    auto handles = detail::raws(items);
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_tuple(handles.data(), handles.size(), out, error);
    });
  }

  static ::klisp::result<Type> map(KeyKind key, const Type &value) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_map(static_cast<klisp_key_kind>(key), value.raw(), out, error);
    });
  }

  static ::klisp::result<Type> set(KeyKind key) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_set(static_cast<klisp_key_kind>(key), out, error);
    });
  }

  /// A host-defined opaque type named `name`.
  static ::klisp::result<Type> opaque(std::string_view name) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_opaque(name.data(), name.size(), out, error);
    });
  }

  /// A script-defined opaque type `(deftype ^:opaque name inner)`.
  static ::klisp::result<Type> script_opaque(std::string_view name, const Type &inner) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_script_opaque(name.data(), name.size(), inner.raw(), out, error);
    });
  }

  /// Builds `(map key value)` for any valid key type (`int`, `bool`, `text`,
  /// `Opaque`, `ScriptOpaque`, or `Enum` with key payloads).
  static ::klisp::result<Type> map_with_key(const Type &key, const Type &value) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_map_with_key(key.raw(), value.raw(), out, error);
    });
  }

  /// Builds `(set key)` for any valid key type (`int`, `bool`, `text`,
  /// `Opaque`, `ScriptOpaque`, or `Enum` with key payloads).
  static ::klisp::result<Type> set_with_key(const Type &key) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_set_with_key(key.raw(), out, error);
    });
  }

  /// Builds `(pipe element)`.
  static ::klisp::result<Type> pipe(const Type &element) {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_pipe(element.raw(), out, error);
    });
  }

  /// A closed record of one or more uniquely named fields.
  static ::klisp::result<Type> record(const std::vector<std::pair<std::string_view, Type>> &fields) {
    detail::named_raws<Type> arrays(fields);
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_record(arrays.names.data(), arrays.lens.data(),
                                   arrays.handles.data(), fields.size(), out, error);
    });
  }

  /// A record holding at least these fields, for io command parameters only.
  static ::klisp::result<Type> open_record(const std::vector<std::pair<std::string_view, Type>> &fields) {
    detail::named_raws<Type> arrays(fields);
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_open_record(arrays.names.data(), arrays.lens.data(),
                                        arrays.handles.data(), fields.size(), out, error);
    });
  }

  /// The nominal enum `name` with tagged variants, each with an optional payload.
  static ::klisp::result<Type> enumeration(
      std::string_view name,
      const std::vector<std::pair<std::string_view, std::optional<Type>>> &variants) {
    std::vector<const char *> tags;
    std::vector<std::size_t> tag_lens;
    std::vector<const klisp_type *> payloads;
    for (const auto &variant : variants) {
      tags.push_back(variant.first.data());
      tag_lens.push_back(variant.first.size());
      payloads.push_back(variant.second ? variant.second->raw() : nullptr);
    }
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_type_new_enum(name.data(), name.size(), tags.data(), tag_lens.data(),
                                 payloads.data(), variants.size(), out, error);
    });
  }

  /// `TypeKind::Invalid` for an empty wrapper.
  TypeKind kind() const noexcept { return static_cast<TypeKind>(klisp_type_get_kind(raw())); }

  /// klisp's text form, as signatures print it.
  ::klisp::result<std::string> to_text() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_type_to_text(raw(), out, error);
    });
  }

  /// The type inside an option.
  ::klisp::result<Type> inner() const { return part(klisp_type_get_inner); }

  /// The `ok` type of a `(result ok err)` type.
  ::klisp::result<Type> result_ok() const { return part(klisp_type_get_result_ok); }

  /// The `err` type of a `(result ok err)` type.
  ::klisp::result<Type> result_err() const { return part(klisp_type_get_result_err); }

  /// The element type of a list.
  ::klisp::result<Type> element() const { return part(klisp_type_get_element); }

  /// The value type of a map.
  ::klisp::result<Type> value_type() const { return part(klisp_type_get_value); }

  /// Items of a tuple, fields of a record, or variants of an enum.
  ::klisp::result<std::size_t> size() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_type_get_length(raw(), out, error);
    });
  }

  ::klisp::result<Type> item(std::size_t index) const { return indexed(klisp_type_get_item, index); }

  /// The key kind of a map or the element kind of a set.
  ::klisp::result<KeyKind> key_kind() const {
    return detail::read<KeyKind>([&](KeyKind *out, klisp_error **error) {
      klisp_key_kind key = KLISP_KEY_KIND_INVALID;
      klisp_status status = klisp_type_get_key_kind(raw(), &key, error);
      *out = static_cast<KeyKind>(key);
      return status;
    });
  }

  /// Name of record field `index`, in bytewise name order.
  ::klisp::result<std::string_view> field_name(std::size_t index) const {
    return indexed_text(klisp_type_get_field_name, index);
  }

  ::klisp::result<Type> field(std::size_t index) const { return indexed(klisp_type_get_field, index); }

  ::klisp::result<std::string_view> enum_name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_type_get_enum_name(raw(), text, len, error);
    });
  }

  /// Tag of enum variant `index`, in bytewise tag order.
  ::klisp::result<std::string_view> tag(std::size_t index) const {
    return indexed_text(klisp_type_get_tag, index);
  }

  ::klisp::result<bool> has_payload(std::size_t index) const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_type_get_has_payload(raw(), index, out, error);
    });
  }

  ::klisp::result<Type> payload(std::size_t index) const { return indexed(klisp_type_get_payload, index); }

  /// The nominal type name of a `TypeKind::Opaque` type.
  ::klisp::result<std::string_view> opaque_name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_type_get_opaque_name(raw(), text, len, error);
    });
  }

  /// The nominal opaque key type name of a map or set whose `key_kind()` is `KeyKind::Opaque`.
  ::klisp::result<std::string_view> key_opaque_name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_type_get_key_opaque_name(raw(), text, len, error);
    });
  }

  /// The nominal type name of a `TypeKind::ScriptOpaque` type.
  ::klisp::result<std::string_view> script_opaque_name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_type_get_script_opaque_name(raw(), text, len, error);
    });
  }

  /// The underlying type of a `TypeKind::ScriptOpaque` type.
  ::klisp::result<Type> script_opaque_inner() const { return part(klisp_type_get_script_opaque_inner); }

  /// The key type of a map or element type of a set as a `Type`.
  ::klisp::result<Type> key_type() const { return part(klisp_type_get_key_type); }

 private:
  using new_fn = klisp_status (*)(klisp_type **, klisp_error **);
  using part_fn = klisp_status (*)(const klisp_type *, klisp_type **, klisp_error **);
  using indexed_fn = klisp_status (*)(const klisp_type *, std::size_t, klisp_type **,
                                      klisp_error **);
  using text_fn = klisp_status (*)(const klisp_type *, std::size_t, const char **, std::size_t *,
                                   klisp_error **);

  static ::klisp::result<Type> scalar(new_fn build) {
    return detail::make<Type>(
        [&](klisp_type **out, klisp_error **error) { return build(out, error); });
  }

  ::klisp::result<Type> part(part_fn get) const {
    return detail::make<Type>(
        [&](klisp_type **out, klisp_error **error) { return get(raw(), out, error); });
  }

  ::klisp::result<Type> indexed(indexed_fn get, std::size_t index) const {
    return detail::make<Type>(
        [&](klisp_type **out, klisp_error **error) { return get(raw(), index, out, error); });
  }

  ::klisp::result<std::string_view> indexed_text(text_fn get, std::size_t index) const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return get(raw(), index, text, len, error);
    });
  }
};

/// The inferred signature of a compiled function: parameter types, return
/// type and effects row. Move-only.
class Signature
    : public detail::handle_owner<Signature,
                                  detail::unique_handle<klisp_signature, klisp_signature_free>> {
 public:
  using handle_owner::release;

  Signature() noexcept = default;

  result<std::vector<Type>> params() const {
    return types(klisp_signature_get_param_count, klisp_signature_get_param);
  }

  /// The return type; inside the option when `ret_optional()`.
  result<Type> ret() const {
    return detail::make<Type>([&](klisp_type **out, klisp_error **error) {
      return klisp_signature_get_return(raw(), out, error);
    });
  }

  /// Whether the function may return `none`.
  result<bool> ret_optional() const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_signature_get_return_optional(raw(), out, error);
    });
  }

  /// Whether the effects row holds `io`, so the function runs through steps.
  result<bool> io() const {
    return detail::read<bool>(
        [&](bool *out, klisp_error **error) { return klisp_signature_get_io(raw(), out, error); });
  }

  /// Whether the effects row carries untagged `io` (an untagged IO command,
  /// pipe terminal, or unrestricted `! #{io}` annotation).
  result<bool> io_untagged() const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_signature_get_io_untagged(raw(), out, error);
    });
  }

  /// Number of host-defined IO capability labels in the effects row.
  result<std::size_t> io_capability_count() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_signature_get_io_capability_count(raw(), out, error);
    });
  }

  /// Host-defined IO capability label `index` (sorted), borrowed from this
  /// `Signature` while it lives.
  result<std::string_view> io_capability(std::size_t index) const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_signature_get_io_capability(raw(), index, text, len, error);
    });
  }

  /// The types the function may `fail` with, ordered by their text form.
  result<std::vector<Type>> fails() const {
    return types(klisp_signature_get_fail_count, klisp_signature_get_fail);
  }

  /// klisp's text form, such as `(int) -> text ! {io}`.
  result<std::string> to_text() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_signature_to_text(raw(), out, error);
    });
  }

 private:
  using count_fn = klisp_status (*)(const klisp_signature *, std::size_t *, klisp_error **);
  using item_fn = klisp_status (*)(const klisp_signature *, std::size_t, klisp_type **,
                                   klisp_error **);

  result<std::vector<Type>> types(count_fn count, item_fn item) const {
    result<std::size_t> len = detail::read<std::size_t>(
        [&](std::size_t *out, klisp_error **error) { return count(raw(), out, error); });
    if (!len) {
      return unexpected<Error>(std::move(len).error());
    }
    std::vector<Type> all;
    all.reserve(*len);
    for (std::size_t i = 0; i < *len; ++i) {
      result<Type> one = detail::make<Type>(
          [&](klisp_type **out, klisp_error **error) { return item(raw(), i, out, error); });
      if (!one) {
        return unexpected<Error>(std::move(one).error());
      }
      all.push_back(std::move(one).value());
    }
    return all;
  }
};

/// What a call runs under (`klisp_limits`): fuel, recursion depth, a built-in
/// memory cap, the io step limit, and optional cancel and memory budget
/// callbacks. Move-only; the callbacks move with it.
///
/// Callbacks run only on the thread making the call, during it. A `Limits`
/// shared by calls on several threads runs its callbacks concurrently, so
/// they must then be thread-safe. A callback must not change the `Limits`
/// in use: `set_cancel` or `set_budget` inside a callback destroys the
/// running `std::function`. With exceptions enabled, a cancel check that
/// throws cancels the call (`CallError::Cancelled`), a charge that throws
/// refuses the bytes (`CallError::Memory`), and a release that throws is
/// ignored.
///
/// `release()` is deleted: the C handle points into callbacks this wrapper
/// owns, so it cannot outlive the wrapper.
class Limits
    : public detail::handle_owner<Limits, detail::unique_handle<klisp_limits, klisp_limits_free>> {
 public:
  raw_type *release() noexcept = delete;

  /// Returns true to stop the call.
  using Cancel = std::function<bool()>;
  /// Returns true to grant `bytes`, false to refuse them.
  using Charge = std::function<bool(std::size_t bytes)>;
  /// Gives back `bytes` granted before.
  using Release = std::function<void(std::size_t bytes)>;

  Limits() noexcept = default;

  /// `KLISP_DEFAULT_FUEL`, `KLISP_DEFAULT_MAX_DEPTH`, no memory cap, no callbacks.
  static result<Limits> create() {
    return detail::make<Limits>(
        [](klisp_limits **out, klisp_error **error) { return klisp_limits_new(out, error); });
  }

  result<void> set_fuel(std::uint64_t fuel) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_limits_set_fuel(raw(), fuel, &error), error);
  }

  result<void> set_max_depth(std::size_t max_depth) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_limits_set_max_depth(raw(), max_depth, &error), error);
  }

  /// Maximum expanded pipe operator count permitted while building pipes.
  result<void> set_max_pipe_operators(std::size_t max_operators) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_limits_set_max_pipe_operators(raw(), max_operators, &error),
                             error);
  }

  /// At most `bytes` of heap at once per call; `SIZE_MAX` means no cap.
  result<void> set_memory_cap(std::size_t bytes) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_limits_set_memory_cap(raw(), bytes, &error), error);
  }

  /// The io commands one chain of steps may issue.
  result<void> set_max_steps(std::size_t max_steps) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_limits_set_max_steps(raw(), max_steps, &error), error);
  }

  /// Sets the cancel check, or removes it when `cancel` is empty.
  result<void> set_cancel(Cancel cancel) {
    std::unique_ptr<Cancel> owned = cancel ? std::make_unique<Cancel>(std::move(cancel)) : nullptr;
    klisp_error *error = nullptr;
    klisp_status status = klisp_limits_set_cancel(raw(), owned ? &cancel_trampoline : nullptr,
                                                  owned.get(), &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    cancel_ = std::move(owned);
    return {};
  }

  /// Sets the memory budget, or removes it when both are empty. Exactly one
  /// empty is refused and keeps the budget set before.
  result<void> set_budget(Charge charge, Release release) {
    std::unique_ptr<Budget> owned;
    if (charge || release) {
      owned = std::make_unique<Budget>(Budget{std::move(charge), std::move(release)});
    }
    klisp_error *error = nullptr;
    klisp_status status = klisp_limits_set_budget(
        raw(), owned && owned->charge ? &charge_trampoline : nullptr,
        owned && owned->release ? &release_trampoline : nullptr, owned.get(), &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    budget_ = std::move(owned);
    return {};
  }

 private:
  struct Budget {
    Charge charge;
    Release release;
  };

  static bool cancel_trampoline(void *user_data) noexcept {
    return detail::guarded([&] { return (*static_cast<Cancel *>(user_data))(); },
                           [](const char *) { return true; });
  }

  static bool charge_trampoline(void *user_data, std::size_t bytes) noexcept {
    return detail::guarded([&] { return static_cast<Budget *>(user_data)->charge(bytes); },
                           [](const char *) { return false; });
  }

  static void release_trampoline(void *user_data, std::size_t bytes) noexcept {
    detail::guarded([&] { static_cast<Budget *>(user_data)->release(bytes); },
                    [](const char *) {});
  }

  std::unique_ptr<Cancel> cancel_;
  std::unique_ptr<Budget> budget_;
};

/// The result of one `CompiledFn::call` and the evaluation steps it took
/// (0 when the call was refused before running).
struct [[nodiscard]] CallOutcome {
  ::klisp::result<Value> result;
  std::uint64_t fuel_used = 0;
};

/// The result of `CompiledFn::call_batch` (fail-fast): either one result value
/// per row or the error of the first failing row at `failed_row`, along with
/// the total evaluation steps taken across evaluated rows.
struct [[nodiscard]] BatchCallOutcome {
  ::klisp::result<std::vector<Value>> result;
  std::size_t failed_row = 0;
  std::uint64_t total_fuel_used = 0;
};

/// The result of `CompiledFn::call_batch_all` (continue-on-error): either one
/// `result<Value>` per row or an API-level error if the batch itself was
/// refused, along with the total evaluation steps taken across all rows.
struct [[nodiscard]] BatchCallAllOutcome {
  ::klisp::result<std::vector<::klisp::result<Value>>> result;
  std::uint64_t total_fuel_used = 0;
};

class Journal;
class Dialect;
class IoCache;
struct StepOutcome;

/// A type-checked function compiled to bytecode (`klisp_compiled_fn`).
/// Immutable and shareable across threads; copying adds a reference.
class CompiledFn
    : public detail::handle_owner<
          CompiledFn,
          detail::shared_handle<klisp_compiled_fn, klisp_compiled_fn_free, klisp_compiled_fn_clone>> {
 public:
  using handle_owner::release;

  CompiledFn() noexcept = default;

  /// Restores a function from artifact text under the default source limits.
  static result<CompiledFn> from_artifact_text(std::string_view text) {
    return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
      return klisp_compiled_fn_from_artifact_text(text.data(), text.size(), out, error);
    });
  }

  /// Restores a function from artifact text no longer than `max_bytes`.
  static result<CompiledFn> from_artifact_text_with(std::string_view text,
                                                    std::size_t max_bytes) {
    return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
      return klisp_compiled_fn_from_artifact_text_with(text.data(), text.size(), max_bytes, out,
                                                       error);
    });
  }

  /// Restores a function from artifact text bound to `dialect` under default source limits.
  static result<CompiledFn> from_artifact_text_with_dialect(const Dialect &dialect,
                                                            std::string_view text);

  /// Restores a function from artifact text bound to `dialect` no longer than `max_bytes`.
  static result<CompiledFn> from_artifact_text_with_dialect_and_limits(const Dialect &dialect,
                                                                       std::string_view text,
                                                                       std::size_t max_bytes);

  /// The declared name, valid only while this object lives.
  result<std::string_view> name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_compiled_fn_get_name(raw(), text, len, error);
    });
  }

  /// The macro-free source, valid only while this object lives.
  result<std::string_view> expanded() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_compiled_fn_get_expanded(raw(), text, len, error);
    });
  }

  result<Signature> signature() const {
    return detail::make<Signature>([&](klisp_signature **out, klisp_error **error) {
      return klisp_compiled_fn_get_signature(raw(), out, error);
    });
  }

  /// Calls a pure function under the default limits.
  CallOutcome call(const std::vector<Value> &args) const { return invoke(args, nullptr); }

  /// Calls a pure function under `limits`; an empty `limits` means the defaults.
  CallOutcome call(const std::vector<Value> &args, const Limits &limits) const {
    return invoke(args, limits.raw());
  }

  /// Calls a pure function over a batch of argument rows under the default
  /// limits, stopping at the first failing row (`klisp_compiled_fn_call_batch`).
  BatchCallOutcome call_batch(const std::vector<std::vector<Value>> &rows) const {
    return invoke_batch_rows(rows, nullptr);
  }

  /// Calls a pure function over a batch of argument rows under `limits` (per-row
  /// fuel and memory limits, shared cancel check), stopping at the first failing row.
  BatchCallOutcome call_batch(const std::vector<std::vector<Value>> &rows,
                              const Limits &limits) const {
    return invoke_batch_rows(rows, limits.raw());
  }

  /// Calls a pure function over all argument rows under the default limits
  /// without stopping on per-row errors (`klisp_compiled_fn_call_batch_all`).
  BatchCallAllOutcome call_batch_all(const std::vector<std::vector<Value>> &rows) const {
    return invoke_batch_all_rows(rows, nullptr);
  }

  /// Calls a pure function over all argument rows under `limits` without
  /// stopping on per-row errors.
  BatchCallAllOutcome call_batch_all(const std::vector<std::vector<Value>> &rows,
                                     const Limits &limits) const {
    return invoke_batch_all_rows(rows, limits.raw());
  }

  /// Runs an io function until it finishes or issues a command `journal`
  /// does not record (`CompiledFn::step`). The host runs the command, pushes
  /// its entry and steps again with the same arguments. `limits` (empty for
  /// the defaults) bounds the whole chain; `fuel_spent` is the sum of the
  /// chain's earlier `fuel_used`.
  [[nodiscard]] StepOutcome step(const std::vector<Value> &args, const Journal &journal,
                                 const Limits &limits = Limits(),
                                 std::uint64_t fuel_spent = 0) const;

  /// `step` that resumes from `cache` instead of replaying when `journal`
  /// extends the journal the cache last suspended on by one entry, and
  /// leaves `cache` holding this step's suspension.
  [[nodiscard]] StepOutcome step_cached(const std::vector<Value> &args, const Journal &journal,
                                        IoCache &cache, const Limits &limits = Limits(),
                                        std::uint64_t fuel_spent = 0) const;

  /// Returns true when `func` has a non-empty effect row (`io` or `fail`).
  result<bool> func_has_effects(const Func &func) const;

  /// Invokes a captured pure `Func` with `args` under `limits`.
  CallOutcome apply_func(const Func &func, const std::vector<Value> &args,
                         const Limits &limits = Limits()) const;

  /// Steps a captured effectful `Func` with `args` against `journal`.
  [[nodiscard]] StepOutcome step_func(const Func &func, const std::vector<Value> &args,
                                      const Journal &journal, const Limits &limits = Limits(),
                                      std::uint64_t fuel_spent = 0) const;

  /// Versioned EDN artifact text: signature, expanded source and bytecode.
  result<std::string> to_artifact_text() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_compiled_fn_to_artifact_text(raw(), out, error);
    });
  }

  /// Versioned EDN artifact text, failing with `ErrorKind::Artifact` if this
  /// function was produced by linking external dependencies.
  result<std::string> try_to_artifact_text() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_compiled_fn_try_to_artifact_text(raw(), out, error);
    });
  }

  /// True when this function has no unresolved external dependencies.
  bool is_linked() const noexcept { return klisp_compiled_fn_is_linked(raw()); }

  /// Number of unresolved external function dependencies.
  result<std::size_t> extern_count() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_compiled_fn_extern_count(raw(), out, error);
    });
  }

  /// Name of extern dependency `index`, valid while this object lives.
  result<std::string_view> extern_name(std::size_t index) const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_compiled_fn_extern_name(raw(), index, text, len, error);
    });
  }

  /// Signature of extern dependency `index`.
  result<Signature> extern_signature(std::size_t index) const {
    return detail::make<Signature>([&](klisp_signature **out, klisp_error **error) {
      return klisp_compiled_fn_extern_signature(raw(), index, out, error);
    });
  }

#if defined(KLISP_FEATURE_MODULES)
  /// Callback resolving an extern name to its compiled function, `std::nullopt`
  /// if missing, or an error message.
  using LinkResolver =
      std::function<result<std::optional<CompiledFn>, std::string>(std::string_view)>;

  /// Links this function against its transitive `:externs` dependencies.
  result<CompiledFn> link(const LinkResolver &resolver) const;
#endif

 private:
  CallOutcome invoke(const std::vector<Value> &args, const klisp_limits *limits) const {
    auto handles = detail::raws(args);
    klisp_value *out = nullptr;
    std::uint64_t fuel_used = 0;
    klisp_error *error = nullptr;
    klisp_status status = klisp_compiled_fn_call(raw(), handles.data(), handles.size(), limits,
                                                 &out, &fuel_used, &error);
    if (status != KLISP_STATUS_OK) {
      return CallOutcome{detail::failure(status, error), fuel_used};
    }
    return CallOutcome{Value::adopt(out), fuel_used};
  }

  static bool flatten_rows(const std::vector<std::vector<Value>> &rows,
                           std::vector<const klisp_value *> &handles, std::size_t &arity) {
    arity = rows.empty() ? 0 : rows[0].size();
    for (const auto &row : rows) {
      if (row.size() != arity) {
        return false;
      }
    }
    handles.reserve(rows.size() * arity);
    for (const auto &row : rows) {
      for (const Value &arg : row) {
        handles.push_back(arg.raw());
      }
    }
    return true;
  }

  BatchCallOutcome invoke_batch_rows(const std::vector<std::vector<Value>> &rows,
                                     const klisp_limits *limits) const {
    std::vector<const klisp_value *> handles;
    std::size_t arity = 0;
    if (!flatten_rows(rows, handles, arity)) {
      return BatchCallOutcome{detail::failure(KLISP_STATUS_INVALID_ARGUMENT, nullptr), 0, 0};
    }
    std::size_t row_count = rows.size();
    std::vector<klisp_value *> raw_results(row_count, nullptr);
    std::size_t failed_row = 0;
    std::uint64_t total_fuel_used = 0;
    klisp_error *error = nullptr;
    klisp_status status = klisp_compiled_fn_call_batch(
        raw(), handles.empty() ? nullptr : handles.data(), row_count, arity, limits,
        raw_results.empty() ? nullptr : raw_results.data(), &failed_row, &total_fuel_used, &error);
    if (status != KLISP_STATUS_OK) {
      for (klisp_value *v : raw_results) {
        klisp_value_free(v);
      }
      return BatchCallOutcome{detail::failure(status, error), failed_row, total_fuel_used};
    }
    std::vector<Value> results;
    results.reserve(row_count);
    for (klisp_value *v : raw_results) {
      results.push_back(Value::adopt(v));
    }
    return BatchCallOutcome{std::move(results), 0, total_fuel_used};
  }

  BatchCallAllOutcome invoke_batch_all_rows(const std::vector<std::vector<Value>> &rows,
                                            const klisp_limits *limits) const {
    std::vector<const klisp_value *> handles;
    std::size_t arity = 0;
    if (!flatten_rows(rows, handles, arity)) {
      return BatchCallAllOutcome{detail::failure(KLISP_STATUS_INVALID_ARGUMENT, nullptr), 0};
    }
    std::size_t row_count = rows.size();
    std::vector<klisp_value *> raw_results(row_count, nullptr);
    std::vector<klisp_error *> raw_errors(row_count, nullptr);
    std::uint64_t total_fuel_used = 0;
    klisp_error *error = nullptr;
    klisp_status status = klisp_compiled_fn_call_batch_all(
        raw(), handles.empty() ? nullptr : handles.data(), row_count, arity, limits,
        raw_results.empty() ? nullptr : raw_results.data(),
        raw_errors.empty() ? nullptr : raw_errors.data(), &total_fuel_used, &error);
    if (status != KLISP_STATUS_OK) {
      for (klisp_value *v : raw_results) {
        klisp_value_free(v);
      }
      for (klisp_error *e : raw_errors) {
        klisp_error_free(e);
      }
      return BatchCallAllOutcome{detail::failure(status, error), total_fuel_used};
    }
    std::vector<::klisp::result<Value>> results;
    results.reserve(row_count);
    for (std::size_t i = 0; i < row_count; ++i) {
      if (raw_errors[i] != nullptr) {
        klisp_value_free(raw_results[i]);
        results.push_back(detail::failure(KLISP_STATUS_CALL_ERROR, raw_errors[i]));
      } else {
        results.push_back(Value::adopt(raw_results[i]));
      }
    }
    return BatchCallAllOutcome{std::move(results), total_fuel_used};
  }
};

/// The macro-free source in artifact text, whatever its format version.
inline result<std::string> artifact_expanded_text(std::string_view text) {
  return detail::take_string([&](klisp_string **out, klisp_error **error) {
    return klisp_artifact_expanded_text(text.data(), text.size(), out, error);
  });
}

/// `artifact_expanded_text` for text no longer than `max_bytes`.
inline result<std::string> artifact_expanded_text_with(std::string_view text,
                                                       std::size_t max_bytes) {
  return detail::take_string([&](klisp_string **out, klisp_error **error) {
    return klisp_artifact_expanded_text_with(text.data(), text.size(), max_bytes, out, error);
  });
}

/// The largest source and the deepest nesting a declaration may have.
struct SourceLimits {
  std::size_t max_bytes = KLISP_DEFAULT_MAX_SOURCE_BYTES;
  std::size_t max_nesting = KLISP_DEFAULT_MAX_NESTING;
};

/// Bounds on type-arena growth and signature copy-out node counts.
struct TypeLimits {
  std::size_t max_nodes = KLISP_DEFAULT_MAX_TYPE_NODES;
};

/// Bounds on macro expansion.
struct ExpansionLimits {
  std::size_t max_depth = KLISP_DEFAULT_MAX_EXPANSION_DEPTH;
  std::size_t max_nodes = KLISP_DEFAULT_MAX_EXPANSION_NODES;
  std::size_t max_nesting = KLISP_DEFAULT_MAX_NESTING;
};

#if defined(KLISP_FEATURE_INCLUDE)
/// An include loader: the source text of the include `name`, or an error
/// message that refuses it. klisp may call it from several threads at once,
/// so it must be thread-safe. With exceptions enabled, an exception it throws
/// refuses the include with the exception's message.
using Loader = std::function<result<std::string, std::string>(std::string_view name)>;
#endif

/// An immutable dialect (`klisp_dialect`) every `declare_with*` takes.
/// Shareable across threads; copying adds a reference.
class Dialect
    : public detail::handle_owner<
          Dialect, detail::shared_handle<klisp_dialect, klisp_dialect_free, klisp_dialect_clone>> {
 public:
  using handle_owner::release;

  Dialect() noexcept = default;

  result<SourceLimits> source_limits() const {
    return detail::read<SourceLimits>([&](SourceLimits *out, klisp_error **error) {
      return klisp_dialect_get_source_limits(raw(), &out->max_bytes, &out->max_nesting, error);
    });
  }

  result<TypeLimits> type_limits() const {
    return detail::read<TypeLimits>([&](TypeLimits *out, klisp_error **error) {
      return klisp_dialect_get_type_limits(raw(), &out->max_nodes, error);
    });
  }

  result<ExpansionLimits> expansion_limits() const {
    return detail::read<ExpansionLimits>([&](ExpansionLimits *out, klisp_error **error) {
      return klisp_dialect_get_expansion_limits(raw(), &out->max_depth, &out->max_nodes,
                                                &out->max_nesting, error);
    });
  }

  /// Whether user source may not define macros with `defsyntax`.
  result<bool> user_macros_forbidden() const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_dialect_get_user_macros_forbidden(raw(), out, error);
    });
  }
};

/// Non-owning execution context passed to a pure host function callback.
class PureCallCtx {
 public:
  explicit PureCallCtx(klisp_pure_call_ctx *raw) noexcept : raw_(raw) {}

  klisp_pure_call_ctx *raw() const noexcept { return raw_; }

  result<void> set_value(const Value &value) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_pure_call_ctx_set_value(raw_, value.raw(), &error), error);
  }

  result<void> set_error(std::string_view message) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_pure_call_ctx_set_error(raw_, message.data(), message.size(), &error), error);
  }

  result<bool> charge_fuel(std::uint64_t cost) {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_pure_call_ctx_charge_fuel(raw_, cost, out, error);
    });
  }

  result<std::uint64_t> fuel_remaining() const {
    return detail::read<std::uint64_t>([&](std::uint64_t *out, klisp_error **error) {
      return klisp_pure_call_ctx_fuel_remaining(raw_, out, error);
    });
  }

  result<bool> charge_memory(std::size_t bytes) {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_pure_call_ctx_charge_memory(raw_, bytes, out, error);
    });
  }

  result<bool> is_cancelled() const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_pure_call_ctx_is_cancelled(raw_, out, error);
    });
  }

 private:
  klisp_pure_call_ctx *raw_;
};

/// Scoped helper for registering operations under one named host effect
/// (`Dialect::effect` / `EffectBuilder::op`). Borrows the parent
/// `DialectBuilder` and effect name; do not let it outlive the `effect(...)`
/// call.
class EffectBuilder {
 public:
  /// Registers an IO operation belonging to this effect group.
  result<void> op(std::string_view op_name, const std::vector<Type> &params, const Type &ret) {
    auto handles = detail::raws(params);
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_effect_op(builder_, effect_.data(), effect_.size(),
                                            op_name.data(), op_name.size(), handles.data(),
                                            handles.size(), ret.raw(), &error),
        error);
  }

 private:
  friend class DialectBuilder;
  EffectBuilder(klisp_dialect_builder *builder, std::string_view effect) noexcept
      : builder_(builder), effect_(effect) {}

  klisp_dialect_builder *builder_;
  std::string_view effect_;
};

/// A mutable dialect under construction (`klisp_dialect_builder`, Rust's
/// `Dialect` builder). Move-only and not thread-safe. `build()` copies its
/// current settings into a new `Dialect` and leaves it usable for variants.
class DialectBuilder
    : public detail::handle_owner<
          DialectBuilder, detail::unique_handle<klisp_dialect_builder, klisp_dialect_builder_free>> {
 public:
  using handle_owner::release;

  DialectBuilder() noexcept = default;

  /// Default limits, no preludes, no reserved names, no loader.
  static result<DialectBuilder> create() {
    return detail::make<DialectBuilder>([](klisp_dialect_builder **out, klisp_error **error) {
      return klisp_dialect_builder_new(out, error);
    });
  }

  result<Dialect> build() const {
    return detail::make<Dialect>([&](klisp_dialect **out, klisp_error **error) {
      return klisp_dialect_build(raw(), out, error);
    });
  }

  result<void> with_source_limits(std::size_t max_bytes, std::size_t max_nesting) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_set_source_limits(raw(), max_bytes, max_nesting, &error), error);
  }

  result<void> with_type_limits(std::size_t max_nodes) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_dialect_builder_set_type_limits(raw(), max_nodes, &error),
                             error);
  }

  /// Reserves names user source may use but not define or bind.
  result<void> reserve_names(const std::vector<std::string_view> &names) {
    detail::text_arrays arrays(names);
    klisp_error *error = nullptr;
    return detail::to_result(klisp_dialect_builder_reserve_names(raw(), arrays.data.data(),
                                                                 arrays.lens.data(),
                                                                 names.size(), &error),
                             error);
  }

  /// Adds a macro prelude of `defsyntax` forms after those added before.
  result<void> prelude(std::string_view source) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_prelude(raw(), source.data(), source.size(), &error), error);
  }

  result<void> with_core_prelude() {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_dialect_builder_add_core_prelude(raw(), &error), error);
  }

  result<void> with_standard_prelude() {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_dialect_builder_add_standard_prelude(raw(), &error), error);
  }

  result<void> with_expansion_limits(std::size_t max_depth, std::size_t max_nodes,
                                     std::size_t max_nesting) {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_dialect_builder_set_expansion_limits(
                                 raw(), max_depth, max_nodes, max_nesting, &error),
                             error);
  }

  result<void> forbid_user_macros(bool forbid) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_set_forbid_user_macros(raw(), forbid, &error), error);
  }

#if defined(KLISP_FEATURE_MODULES)
  result<void> with_module_prelude() {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_dialect_builder_add_module_prelude(raw(), &error), error);
  }
#endif

#if defined(KLISP_FEATURE_INCLUDE)
  /// Sets the include loader, replacing any set before. klisp keeps `load`
  /// until this builder and every dialect built with it are gone. An empty
  /// `load` is refused.
  result<void> with_loader(Loader load) {
    std::unique_ptr<Loader> owned = load ? std::make_unique<Loader>(std::move(load)) : nullptr;
    klisp_error *error = nullptr;
    klisp_status status = klisp_dialect_builder_set_loader(
        raw(), owned ? &load_trampoline : nullptr, owned.get(), &free_loader, &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    owned.release();
    return {};
  }
#endif

#if defined(KLISP_FEATURE_FS_LOADER)
  /// Sets klisp's confined file-system loader rooted at `root`.
  result<void> with_fs_loader(std::string_view root) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_set_fs_loader(raw(), root.data(), root.size(), &error), error);
  }
#endif

  /// Registers the host io command `name` with its parameter and return types.
  result<void> command(std::string_view name, const std::vector<Type> &params, const Type &ret) {
    auto handles = detail::raws(params);
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_command(raw(), name.data(), name.size(), handles.data(),
                                          handles.size(), ret.raw(), &error),
        error);
  }

  /// Registers the host io command `name` with its parameter types, return
  /// type, and host-defined IO capability labels.
  result<void> command(std::string_view name, const std::vector<Type> &params, const Type &ret,
                       const std::vector<std::string_view> &capabilities) {
    auto handles = detail::raws(params);
    detail::text_arrays cap_arrays(capabilities);
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_command_with_capabilities(
            raw(), name.data(), name.size(), handles.data(), handles.size(), ret.raw(),
            cap_arrays.data.data(), cap_arrays.lens.data(), capabilities.size(), &error),
        error);
  }

  /// Registers a named host effect capability (`Dialect::effect` /
  /// `Dialect::io_capability`) with no operations yet.
  result<void> effect(std::string_view name) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_effect(raw(), name.data(), name.size(), &error), error);
  }

  /// Registers a host IO operation belonging to the named effect `effect_name`.
  result<void> effect_op(std::string_view effect_name, std::string_view op_name,
                         const std::vector<Type> &params, const Type &ret) {
    auto handles = detail::raws(params);
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_effect_op(raw(), effect_name.data(), effect_name.size(),
                                            op_name.data(), op_name.size(), handles.data(),
                                            handles.size(), ret.raw(), &error),
        error);
  }

  /// Registers a named host effect `name` and invokes `build(EffectBuilder &)`
  /// to register its operations. `build` returns `result<void>`.
  template <typename F>
  result<void> effect(std::string_view name, F &&build) {
    result<void> added = effect(name);
    if (!added) {
      return added;
    }
    EffectBuilder group(raw(), name);
    return build(group);
  }

  /// Registers the host pipe source `name` with its parameter and element types.
  result<void> pipe_source(std::string_view name, const std::vector<Type> &params,
                           const Type &element) {
    auto handles = detail::raws(params);
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_pipe_source(raw(), name.data(), name.size(), handles.data(),
                                              handles.size(), element.raw(), &error),
        error);
  }

  /// Registers a host bytes-backed opaque type `name` with opt-in `key` and `ord` flags.
  result<void> opaque_type(std::string_view name, bool key = false, bool ord = false) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_opaque_type(raw(), name.data(), name.size(), key, ord, &error),
        error);
  }

  using DynDecodeFn =
      std::function<result<std::vector<std::uint8_t>, std::string>(const Value &)>;
  using DynEncodeFn =
      std::function<result<Value, std::string>(const std::uint8_t *, std::size_t)>;

  /// Registers a host dynamic codec for the registered opaque type `type_name`
  /// using raw C callbacks.
  result<void> add_opaque_dyn_codec(std::string_view type_name, klisp_dyn_decode_fn decode_cb,
                                    klisp_dyn_encode_fn encode_cb, void *user_data = nullptr,
                                    klisp_user_data_free_fn free_user_data = nullptr) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_opaque_dyn_codec(raw(), type_name.data(), type_name.size(),
                                                   decode_cb, encode_cb, user_data, free_user_data,
                                                   &error),
        error);
  }

  /// Registers a host dynamic codec for the registered opaque type `type_name`
  /// backed by thread-safe C++ functors.
  result<void> add_opaque_dyn_codec(std::string_view type_name, DynDecodeFn decode_fn,
                                    DynEncodeFn encode_fn) {
    std::unique_ptr<DynCodec> owned;
    if (decode_fn && encode_fn) {
      owned = std::make_unique<DynCodec>(DynCodec{std::move(decode_fn), std::move(encode_fn)});
    }
    klisp_error *error = nullptr;
    klisp_status status = klisp_dialect_builder_add_opaque_dyn_codec(
        raw(), type_name.data(), type_name.size(),
        owned ? &dyn_decode_trampoline : nullptr, owned ? &dyn_encode_trampoline : nullptr,
        owned.get(), &free_dyn_codec, &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    owned.release();
    return {};
  }

  using PureFn = std::function<void(const std::vector<Value> &, PureCallCtx &)>;

  /// Registers a pure, deterministic host function `name` using a raw C callback.
  result<void> add_pure_fn(std::string_view name, const std::vector<Type> &params, const Type &ret,
                           klisp_pure_fn callback, void *user_data = nullptr,
                           klisp_user_data_free_fn free_user_data = nullptr) {
    auto handles = detail::raws(params);
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_dialect_builder_add_pure_fn(raw(), name.data(), name.size(), handles.data(),
                                          handles.size(), ret.raw(), callback, user_data,
                                          free_user_data, &error),
        error);
  }

  /// Registers a pure, deterministic host function `name` backed by a thread-safe functor.
  result<void> add_pure_fn(std::string_view name, const std::vector<Type> &params, const Type &ret,
                           PureFn fn) {
    std::unique_ptr<PureFn> owned = fn ? std::make_unique<PureFn>(std::move(fn)) : nullptr;
    auto handles = detail::raws(params);
    klisp_error *error = nullptr;
    klisp_status status = klisp_dialect_builder_add_pure_fn(
        raw(), name.data(), name.size(), handles.data(), handles.size(), ret.raw(),
        owned ? &pure_fn_trampoline : nullptr, owned.get(), &free_pure_fn, &error);
    if (status != KLISP_STATUS_OK) {
      return detail::failure(status, error);
    }
    owned.release();
    return {};
  }

 private:
  static void pure_fn_trampoline(void *user_data, const klisp_value *const *args,
                                 std::size_t args_len, klisp_pure_call_ctx *raw_ctx) noexcept {
    const PureFn &fn = *static_cast<const PureFn *>(user_data);
    detail::guarded(
        [&] {
          std::vector<Value> values;
          values.reserve(args_len);
          for (std::size_t i = 0; i < args_len; ++i) {
            values.push_back(Value::adopt(klisp_value_clone(args[i])));
          }
          PureCallCtx ctx(raw_ctx);
          fn(values, ctx);
        },
        [&](const char *message) {
          klisp_pure_call_ctx_set_error(raw_ctx, message, std::strlen(message), nullptr);
        });
  }

  static void free_pure_fn(void *user_data) noexcept {
    delete static_cast<PureFn *>(user_data);
  }

  struct DynCodec {
    DynDecodeFn decode;
    DynEncodeFn encode;
  };

  static void dyn_decode_trampoline(void *user_data, const klisp_value *dyn_val,
                                    klisp_dyn_decode_result *res) noexcept {
    const DynCodec &codec = *static_cast<const DynCodec *>(user_data);
    detail::guarded(
        [&] {
          Value val = Value::adopt(klisp_value_clone(dyn_val));
          result<std::vector<std::uint8_t>, std::string> out = codec.decode(val);
          if (out) {
            klisp_dyn_decode_result_set_bytes(
                res, out->empty() ? nullptr : out->data(), out->size(), nullptr);
          } else {
            klisp_dyn_decode_result_set_error(res, out.error().data(), out.error().size(),
                                              nullptr);
          }
        },
        [&](const char *message) {
          klisp_dyn_decode_result_set_error(res, message, std::strlen(message), nullptr);
        });
  }

  static void dyn_encode_trampoline(void *user_data, const std::uint8_t *bytes,
                                    std::size_t bytes_len,
                                    klisp_dyn_encode_result *res) noexcept {
    const DynCodec &codec = *static_cast<const DynCodec *>(user_data);
    detail::guarded(
        [&] {
          result<Value, std::string> out = codec.encode(bytes, bytes_len);
          if (out) {
            klisp_error *err = nullptr;
            if (klisp_dyn_encode_result_set_dyn(res, out->raw(), &err) != KLISP_STATUS_OK) {
              Error wrapped(KLISP_STATUS_INVALID_ARGUMENT, err);
              std::string_view msg = wrapped.message();
              klisp_dyn_encode_result_set_error(res, msg.data(), msg.size(), nullptr);
            }
          } else {
            klisp_dyn_encode_result_set_error(res, out.error().data(), out.error().size(),
                                              nullptr);
          }
        },
        [&](const char *message) {
          klisp_dyn_encode_result_set_error(res, message, std::strlen(message), nullptr);
        });
  }

  static void free_dyn_codec(void *user_data) noexcept {
    delete static_cast<DynCodec *>(user_data);
  }
#if defined(KLISP_FEATURE_INCLUDE)
  static void load_trampoline(void *user_data, const char *name, std::size_t name_len,
                              klisp_loader_result *answer) noexcept {
    const Loader &load = *static_cast<const Loader *>(user_data);
    detail::guarded(
        [&] {
          result<std::string, std::string> text = load(std::string_view(name, name_len));
          if (text) {
            klisp_loader_result_set_text(answer, text->data(), text->size(), nullptr);
          } else {
            klisp_loader_result_set_error(answer, text.error().data(), text.error().size(),
                                          nullptr);
          }
        },
        [&](const char *message) {
          klisp_loader_result_set_error(answer, message, std::strlen(message), nullptr);
        });
  }

  static void free_loader(void *user_data) noexcept { delete static_cast<Loader *>(user_data); }
#endif
};

/// Declares a pure function under the empty dialect.
inline result<CompiledFn> CompiledFn::from_artifact_text_with_dialect(const Dialect &dialect,
                                                                      std::string_view text) {
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_compiled_fn_from_artifact_text_with_dialect(dialect.raw(), text.data(),
                                                             text.size(), out, error);
  });
}

inline result<CompiledFn> CompiledFn::from_artifact_text_with_dialect_and_limits(
    const Dialect &dialect, std::string_view text, std::size_t max_bytes) {
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_compiled_fn_from_artifact_text_with_dialect_and_limits(
        dialect.raw(), text.data(), text.size(), max_bytes, out, error);
  });
}

inline result<CompiledFn> declare(std::string_view name, std::string_view source) {
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_declare(name.data(), name.size(), source.data(), source.size(), out, error);
  });
}

/// Declares a function under `dialect`; its loader runs on this thread.
inline result<CompiledFn> declare_with(const Dialect &dialect, std::string_view name,
                                       std::string_view source) {
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_declare_with(dialect.raw(), name.data(), name.size(), source.data(),
                              source.size(), out, error);
  });
}

/// The unbound symbols a single-function declaration refers to, sorted.
inline result<std::vector<std::string>> free_symbols(const Dialect &dialect,
                                                     std::string_view source) {
  return detail::take_strings([&](klisp_string_list **out, klisp_error **error) {
    return klisp_free_symbols(dialect.raw(), source.data(), source.size(), out, error);
  });
}

/// Every builtin function name this build resolves.
inline result<std::vector<std::string>> builtin_names() {
  return detail::take_strings(
      [](klisp_string_list **out, klisp_error **error) { return klisp_builtin_names(out, error); });
}

/// Every special form this build reads by name.
inline result<std::vector<std::string>> special_forms() {
  return detail::take_strings(
      [](klisp_string_list **out, klisp_error **error) { return klisp_special_forms(out, error); });
}

/// The pre-expansion summary of one declaration (`klisp::FormInfo`).
struct FormInfo {
  std::optional<std::string> head;
  Position head_pos;
  Position form_pos;
  bool has_defsyntax = false;
  std::size_t byte_len = 0;
};

/// Summarizes one declaration before macro expansion.
inline result<FormInfo> inspect_form(std::string_view source,
                                     std::size_t max_bytes = KLISP_DEFAULT_MAX_SOURCE_BYTES,
                                     std::size_t max_nesting = KLISP_DEFAULT_MAX_NESTING) {
  klisp_form_info *raw = nullptr;
  klisp_error *error = nullptr;
  klisp_status status =
      klisp_inspect_form(source.data(), source.size(), max_bytes, max_nesting, &raw, &error);
  if (status != KLISP_STATUS_OK) {
    return detail::failure(status, error);
  }
  detail::unique_handle<klisp_form_info, klisp_form_info_free> owned(raw);
  FormInfo info;
  const char *head = nullptr;
  std::size_t head_len = 0;
  klisp_form_info_get_head(owned.get(), &head, &head_len, nullptr);
  if (head != nullptr) {
    info.head = std::string(head, head_len);
  }
  klisp_form_info_get_head_position(owned.get(), &info.head_pos.line, &info.head_pos.column,
                                    nullptr);
  klisp_form_info_get_form_position(owned.get(), &info.form_pos.line, &info.form_pos.column,
                                    nullptr);
  klisp_form_info_get_has_defsyntax(owned.get(), &info.has_defsyntax, nullptr);
  klisp_form_info_get_byte_len(owned.get(), &info.byte_len, nullptr);
  return info;
}

/// The byte offset just after the first balanced form of `input`.
inline result<std::size_t> scan_balanced_form(std::string_view input, std::size_t max_bytes,
                                              std::size_t max_nesting) {
  return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
    return klisp_scan_balanced_form(input.data(), input.size(), max_bytes, max_nesting, out,
                                    error);
  });
}

#if defined(KLISP_FEATURE_MODULES)
/// A compiled module of named functions (`klisp_module`). Immutable;
/// copying adds a reference. Functions read from it outlive it.
class Module
    : public detail::handle_owner<
          Module, detail::shared_handle<klisp_module, klisp_module_free, klisp_module_clone>> {
 public:
  using handle_owner::release;

  Module() noexcept = default;

  /// The module name, valid only while this object lives.
  result<std::string_view> name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_module_get_name(raw(), text, len, error);
    });
  }

  /// The number of boundary-typed functions.
  result<std::size_t> size() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_module_get_function_count(raw(), out, error);
    });
  }

  /// The function named `name`; an unlisted name is refused.
  result<CompiledFn> get(std::string_view name) const {
    return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
      return klisp_module_get_function_by_name(raw(), name.data(), name.size(), out, error);
    });
  }

  /// Every boundary-typed function with its name, by name; the names are
  /// valid only while this object lives.
  result<std::vector<std::pair<std::string_view, CompiledFn>>> functions() const {
    result<std::size_t> count = size();
    if (!count) {
      return unexpected<Error>(std::move(count).error());
    }
    std::vector<std::pair<std::string_view, CompiledFn>> all;
    all.reserve(*count);
    for (std::size_t i = 0; i < *count; ++i) {
      result<std::pair<std::string_view, CompiledFn>> one = function_at(i);
      if (!one) {
        return unexpected<Error>(std::move(one).error());
      }
      all.push_back(std::move(one).value());
    }
    return all;
  }

 private:
  result<std::pair<std::string_view, CompiledFn>> function_at(std::size_t index) const {
    result<std::string_view> name =
        detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
          return klisp_module_get_function_name(raw(), index, text, len, error);
        });
    if (!name) {
      return unexpected<Error>(std::move(name).error());
    }
    result<CompiledFn> function =
        detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
          return klisp_module_get_function(raw(), index, out, error);
        });
    if (!function) {
      return unexpected<Error>(std::move(function).error());
    }
    return std::make_pair(*name, std::move(function).value());
  }
};

/// Declares a module of named functions from `def` forms under `dialect`.
inline result<Module> declare_module(const Dialect &dialect, std::string_view name,
                                     std::string_view source) {
  return detail::make<Module>([&](klisp_module **out, klisp_error **error) {
    return klisp_declare_module(dialect.raw(), name.data(), name.size(), source.data(),
                                source.size(), out, error);
  });
}

/// Declares the target function beside named helper functions, given as
/// `(name, source)` pairs; diagnostics inside a helper name it as their source.
inline result<CompiledFn> declare_with_helpers(
    const Dialect &dialect, std::string_view name, std::string_view source,
    const std::vector<std::pair<std::string_view, std::string_view>> &helpers) {
  std::vector<std::string_view> names;
  std::vector<std::string_view> sources;
  for (const auto &helper : helpers) {
    names.push_back(helper.first);
    sources.push_back(helper.second);
  }
  detail::text_arrays name_arrays(names);
  detail::text_arrays source_arrays(sources);
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_declare_with_helpers(dialect.raw(), name.data(), name.size(), source.data(),
                                      source.size(), name_arrays.data.data(),
                                      name_arrays.lens.data(), source_arrays.data.data(),
                                      source_arrays.lens.data(), helpers.size(), out, error);
  });
}

/// Callback resolving an extern symbol to its `Signature`, `std::nullopt` if
/// not an extern, or an error message.
using ExternSigResolver =
    std::function<result<std::optional<Signature>, std::string>(std::string_view)>;

/// Callback resolving an extern symbol to its `CompiledFn`, `std::nullopt` if
/// missing, or an error message.
using LinkResolver = CompiledFn::LinkResolver;

namespace detail {

inline void extern_sig_trampoline(void *user_data, const char *name, std::size_t name_len,
                                  klisp_extern_sig_result *res) noexcept {
  const ExternSigResolver &resolver = *static_cast<const ExternSigResolver *>(user_data);
  guarded(
      [&] {
        result<std::optional<Signature>, std::string> out =
            resolver(std::string_view(name, name_len));
        if (!out) {
          klisp_extern_sig_result_set_error(res, out.error().data(), out.error().size(), nullptr);
        } else if (out->has_value()) {
          klisp_extern_sig_result_set_signature(res, (*out)->raw(), nullptr);
        }
      },
      [&](const char *message) {
        klisp_extern_sig_result_set_error(res, message, std::strlen(message), nullptr);
      });
}

inline void link_resolver_trampoline(void *user_data, const char *name, std::size_t name_len,
                                     klisp_link_result *res) noexcept {
  const LinkResolver &resolver = *static_cast<const LinkResolver *>(user_data);
  guarded(
      [&] {
        result<std::optional<CompiledFn>, std::string> out =
            resolver(std::string_view(name, name_len));
        if (!out) {
          klisp_link_result_set_error(res, out.error().data(), out.error().size(), nullptr);
        } else if (out->has_value()) {
          klisp_link_result_set_fn(res, (*out)->raw(), nullptr);
        }
      },
      [&](const char *message) {
        klisp_link_result_set_error(res, message, std::strlen(message), nullptr);
      });
}

}  // namespace detail

/// Declares a function under `dialect`, compiling free symbols against extern
/// signatures supplied by `resolver` (`klisp_declare_with_externs`).
inline result<CompiledFn> declare_with_externs(const Dialect &dialect, std::string_view name,
                                               std::string_view source,
                                               const ExternSigResolver &resolver) {
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_declare_with_externs(
        dialect.raw(), name.data(), name.size(), source.data(), source.size(),
        resolver ? &detail::extern_sig_trampoline : nullptr,
        const_cast<ExternSigResolver *>(&resolver), out, error);
  });
}

inline result<CompiledFn> CompiledFn::link(const LinkResolver &resolver) const {
  return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
    return klisp_compiled_fn_link(raw(), resolver ? &detail::link_resolver_trampoline : nullptr,
                                  const_cast<LinkResolver *>(&resolver), out, error);
  });
}

/// A set of linked root functions sharing one deduplicated bytecode `ChunkSet`
/// (`klisp_linked_bundle`). Move-only; functions retrieved with `get` outlive it.
class LinkedBundle
    : public detail::handle_owner<
          LinkedBundle, detail::unique_handle<klisp_linked_bundle, klisp_linked_bundle_free>> {
 public:
  using handle_owner::release;

  LinkedBundle() noexcept = default;

  /// Number of root functions in this bundle.
  result<std::size_t> size() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_linked_bundle_len(raw(), out, error);
    });
  }

  /// Retrieves a linked root function by name.
  result<CompiledFn> get(std::string_view name) const {
    return detail::make<CompiledFn>([&](klisp_compiled_fn **out, klisp_error **error) {
      return klisp_linked_bundle_get(raw(), name.data(), name.size(), out, error);
    });
  }
};

/// Multi-entry linker (`klisp_linker`) that merges one or more root functions
/// and their transitive `:externs` into a shared `LinkedBundle`. Move-only.
class Linker
    : public detail::handle_owner<Linker, detail::unique_handle<klisp_linker, klisp_linker_free>> {
 public:
  using handle_owner::release;

  Linker() noexcept = default;

  static result<Linker> create() {
    return detail::make<Linker>(
        [](klisp_linker **out, klisp_error **error) { return klisp_linker_new(out, error); });
  }

  /// Adds a named root function to this linker.
  result<void> add(std::string_view name, const CompiledFn &function) {
    klisp_error *error = nullptr;
    return detail::to_result(
        klisp_linker_add(raw(), name.data(), name.size(), function.raw(), &error), error);
  }

  /// Links all added roots and their transitive `:externs` into a `LinkedBundle`.
  result<LinkedBundle> link(const LinkResolver &resolver) const {
    return detail::make<LinkedBundle>([&](klisp_linked_bundle **out, klisp_error **error) {
      return klisp_linker_link(raw(), resolver ? &detail::link_resolver_trampoline : nullptr,
                               const_cast<LinkResolver *>(&resolver), out, error);
    });
  }
};
#endif

/// The ordered log of completed io commands a stepped function replays
/// (`klisp_journal`, Rust's `Journal`). Move-only and not thread-safe: the
/// host serializes every call on one journal while any call pushes to it.
/// Views it returns are valid until it is changed or destroyed.
class Journal
    : public detail::handle_owner<Journal,
                                  detail::unique_handle<klisp_journal, klisp_journal_free>> {
 public:
  using handle_owner::release;

  Journal() noexcept = default;

  static result<Journal> create() {
    return detail::make<Journal>(
        [](klisp_journal **out, klisp_error **error) { return klisp_journal_new(out, error); });
  }

  /// Reads a journal written by `to_text` under the default source limits.
  static result<Journal> from_text(std::string_view text) {
    return detail::make<Journal>([&](klisp_journal **out, klisp_error **error) {
      return klisp_journal_from_text(text.data(), text.size(), out, error);
    });
  }

  /// Reads a journal from text no longer than `max_bytes`; its values may
  /// nest at any depth.
  static result<Journal> from_text_with(std::string_view text, std::size_t max_bytes) {
    return detail::make<Journal>([&](klisp_journal **out, klisp_error **error) {
      return klisp_journal_from_text_with(text.data(), text.size(), max_bytes, out, error);
    });
  }

  /// Appends a completed command and the value the host produced for it. A
  /// value of the wrong type is not refused here but by the step replaying it.
  result<void> push(std::string_view command, const std::vector<Value> &args,
                    const Value &value) {
    auto handles = detail::raws(args);
    klisp_error *error = nullptr;
    return detail::to_result(klisp_journal_push(raw(), command.data(), command.size(),
                                                handles.data(), handles.size(), value.raw(),
                                                &error),
                             error);
  }

  /// Appends a command that failed with a typed value, which the program's
  /// `recover` or `match` sees on replay.
  result<void> push_failed(std::string_view command, const std::vector<Value> &args,
                           const Value &failed) {
    auto handles = detail::raws(args);
    klisp_error *error = nullptr;
    return detail::to_result(klisp_journal_push_failed(raw(), command.data(), command.size(),
                                                       handles.data(), handles.size(),
                                                       failed.raw(), &error),
                             error);
  }

  /// Appends a completed pipe terminal and its result value.
  result<void> push_pipe(const PipeTerminal &terminal, const Value &value);

  /// Appends a failed pipe terminal and its typed failure value.
  result<void> push_pipe_failed(const PipeTerminal &terminal, const Value &failed);

  /// The number of entries.
  result<std::size_t> size() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_journal_get_length(raw(), out, error);
    });
  }

  /// The command name of entry `index`, in execution order.
  result<std::string_view> entry_command(std::size_t index) const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_journal_get_entry_command(raw(), index, text, len, error);
    });
  }

  /// The arguments of entry `index`.
  result<std::vector<Value>> entry_args(std::size_t index) const {
    result<std::size_t> count = detail::read<std::size_t>(
        [&](std::size_t *out, klisp_error **error) {
          return klisp_journal_get_entry_arg_count(raw(), index, out, error);
        });
    if (!count) {
      return unexpected<Error>(std::move(count).error());
    }
    std::vector<Value> args;
    args.reserve(*count);
    for (std::size_t i = 0; i < *count; ++i) {
      result<Value> arg = detail::make<Value>([&](klisp_value **out, klisp_error **error) {
        return klisp_journal_get_entry_arg(raw(), index, i, out, error);
      });
      if (!arg) {
        return unexpected<Error>(std::move(arg).error());
      }
      args.push_back(std::move(arg).value());
    }
    return args;
  }

  /// The result of entry `index`; `nil` for a failed entry.
  result<Value> entry_result(std::size_t index) const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_journal_get_entry_result(raw(), index, out, error);
    });
  }

  /// Whether entry `index` records a failure.
  result<bool> entry_has_failed(std::size_t index) const {
    return detail::read<bool>([&](bool *out, klisp_error **error) {
      return klisp_journal_get_entry_has_failed(raw(), index, out, error);
    });
  }

  /// The failure of entry `index`: the value given to `push_failed`, or
  /// nothing for an entry that succeeded.
  result<std::optional<Value>> entry_failed(std::size_t index) const {
    result<bool> failed = entry_has_failed(index);
    if (!failed) {
      return unexpected<Error>(std::move(failed).error());
    }
    if (!*failed) {
      return std::optional<Value>();
    }
    result<Value> value = detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_journal_get_entry_failed(raw(), index, out, error);
    });
    if (!value) {
      return unexpected<Error>(std::move(value).error());
    }
    return std::optional<Value>(std::move(value).value());
  }

  /// Versioned klisp data text, with values in `Value::to_edn`'s form.
  result<std::string> to_text() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_journal_to_text(raw(), out, error);
    });
  }
};

/// The continuation cache a cached step keeps between calls so it resumes a
/// suspended function without replaying its journal (`klisp_io_cache`,
/// Rust's `IoCache`). Move-only and not thread-safe.
class IoCache
    : public detail::handle_owner<IoCache,
                                  detail::unique_handle<klisp_io_cache, klisp_io_cache_free>> {
 public:
  using handle_owner::release;

  IoCache() noexcept = default;

  static result<IoCache> create() {
    return detail::make<IoCache>(
        [](klisp_io_cache **out, klisp_error **error) { return klisp_io_cache_new(out, error); });
  }

  /// Restores a cache written by `to_text` under the default source limits.
  static result<IoCache> from_text(std::string_view text) {
    return detail::make<IoCache>([&](klisp_io_cache **out, klisp_error **error) {
      return klisp_io_cache_from_text(text.data(), text.size(), out, error);
    });
  }

  /// Restores a cache from text no longer than `max_bytes`; its values may
  /// nest at any depth.
  static result<IoCache> from_text_with(std::string_view text, std::size_t max_bytes) {
    return detail::make<IoCache>([&](klisp_io_cache **out, klisp_error **error) {
      return klisp_io_cache_from_text_with(text.data(), text.size(), max_bytes, out, error);
    });
  }

  /// The suspended state as versioned EDN text.
  result<std::string> to_text() const {
    return detail::take_string([&](klisp_string **out, klisp_error **error) {
      return klisp_io_cache_to_text(raw(), out, error);
    });
  }
};

/// The head source kind of a `Pipe` (`PipeHead`).
enum class PipeHeadKind : std::int32_t {
  Invalid = KLISP_PIPE_HEAD_KIND_INVALID,
  FromList = KLISP_PIPE_HEAD_KIND_FROM_LIST,
  Empty = KLISP_PIPE_HEAD_KIND_EMPTY,
  Once = KLISP_PIPE_HEAD_KIND_ONCE,
  Iterate = KLISP_PIPE_HEAD_KIND_ITERATE,
  Unfold = KLISP_PIPE_HEAD_KIND_UNFOLD,
  Source = KLISP_PIPE_HEAD_KIND_SOURCE,
  Merge = KLISP_PIPE_HEAD_KIND_MERGE,
  Zip = KLISP_PIPE_HEAD_KIND_ZIP,
  Unknown = KLISP_PIPE_HEAD_KIND_UNKNOWN,
};

/// The operator kind of one stage in a `Pipe` (`PipeStage`).
enum class PipeStageKind : std::int32_t {
  Invalid = KLISP_PIPE_STAGE_KIND_INVALID,
  Map = KLISP_PIPE_STAGE_KIND_MAP,
  Filter = KLISP_PIPE_STAGE_KIND_FILTER,
  FilterMap = KLISP_PIPE_STAGE_KIND_FILTER_MAP,
  FlatMap = KLISP_PIPE_STAGE_KIND_FLAT_MAP,
  Scan = KLISP_PIPE_STAGE_KIND_SCAN,
  Take = KLISP_PIPE_STAGE_KIND_TAKE,
  Drop = KLISP_PIPE_STAGE_KIND_DROP,
  TakeWhile = KLISP_PIPE_STAGE_KIND_TAKE_WHILE,
  Chunks = KLISP_PIPE_STAGE_KIND_CHUNKS,
  Enumerate = KLISP_PIPE_STAGE_KIND_ENUMERATE,
  ChunksTimeout = KLISP_PIPE_STAGE_KIND_CHUNKS_TIMEOUT,
  Throttle = KLISP_PIPE_STAGE_KIND_THROTTLE,
  Debounce = KLISP_PIPE_STAGE_KIND_DEBOUNCE,
  Timeout = KLISP_PIPE_STAGE_KIND_TIMEOUT,
  DelayBy = KLISP_PIPE_STAGE_KIND_DELAY_BY,
  Unknown = KLISP_PIPE_STAGE_KIND_UNKNOWN,
};

/// The terminal operation kind of a `PipeTerminal` (`PipeTerminal`).
enum class PipeTerminalKind : std::int32_t {
  Invalid = KLISP_PIPE_TERMINAL_KIND_INVALID,
  Fold = KLISP_PIPE_TERMINAL_KIND_FOLD,
  Collect = KLISP_PIPE_TERMINAL_KIND_COLLECT,
  First = KLISP_PIPE_TERMINAL_KIND_FIRST,
  Count = KLISP_PIPE_TERMINAL_KIND_COUNT,
  ForEach = KLISP_PIPE_TERMINAL_KIND_FOR_EACH,
  Unknown = KLISP_PIPE_TERMINAL_KIND_UNKNOWN,
};

/// A captured klisp callback function (`klisp_func`). Copying adds a reference.
class Func
    : public detail::handle_owner<
          Func, detail::shared_handle<klisp_func, klisp_func_free, klisp_func_clone>> {
 public:
  using handle_owner::release;

  Func() noexcept = default;
};

/// An immutable stream pipeline blueprint (`klisp_pipe`). Copying adds a reference.
class Pipe
    : public detail::handle_owner<
          Pipe, detail::shared_handle<klisp_pipe, klisp_pipe_free, klisp_pipe_clone>> {
 public:
  using handle_owner::release;

  Pipe() noexcept = default;

  PipeHeadKind head_kind() const noexcept {
    return static_cast<PipeHeadKind>(klisp_pipe_get_head_kind(raw()));
  }

  result<std::size_t> head_list_length() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_pipe_get_head_list_length(raw(), out, error);
    });
  }

  result<Value> head_list_item(std::size_t index) const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_pipe_get_head_list_item(raw(), index, out, error);
    });
  }

  result<Value> head_value() const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_pipe_get_head_value(raw(), out, error);
    });
  }

  result<Func> head_func() const {
    return detail::make<Func>([&](klisp_func **out, klisp_error **error) {
      return klisp_pipe_get_head_func(raw(), out, error);
    });
  }

  result<std::string_view> head_source_name() const {
    return detail::read_text([&](const char **text, std::size_t *len, klisp_error **error) {
      return klisp_pipe_get_head_source_name(raw(), text, len, error);
    });
  }

  result<std::size_t> head_source_arg_count() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_pipe_get_head_source_arg_count(raw(), out, error);
    });
  }

  result<Value> head_source_arg(std::size_t index) const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_pipe_get_head_source_arg(raw(), index, out, error);
    });
  }

  result<std::size_t> head_input_count() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_pipe_get_head_input_count(raw(), out, error);
    });
  }

  result<Pipe> head_input(std::size_t index) const {
    return detail::make<Pipe>([&](klisp_pipe **out, klisp_error **error) {
      return klisp_pipe_get_head_input(raw(), index, out, error);
    });
  }

  result<std::size_t> stage_count() const {
    return detail::read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_pipe_get_stage_count(raw(), out, error);
    });
  }

  PipeStageKind stage_kind(std::size_t index) const noexcept {
    return static_cast<PipeStageKind>(klisp_pipe_get_stage_kind(raw(), index));
  }

  result<Func> stage_func(std::size_t index) const {
    return detail::make<Func>([&](klisp_func **out, klisp_error **error) {
      return klisp_pipe_get_stage_func(raw(), index, out, error);
    });
  }

  result<Value> stage_init(std::size_t index) const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_pipe_get_stage_init(raw(), index, out, error);
    });
  }

  result<std::int64_t> stage_int(std::size_t index) const {
    return detail::read<std::int64_t>([&](std::int64_t *out, klisp_error **error) {
      return klisp_pipe_get_stage_int(raw(), index, out, error);
    });
  }

  result<std::int64_t> stage_timeout_ms(std::size_t index) const {
    return detail::read<std::int64_t>([&](std::int64_t *out, klisp_error **error) {
      return klisp_pipe_get_stage_timeout_ms(raw(), index, out, error);
    });
  }

  /// Opaque identity for the shared stage prefix ending at `index`.
  result<std::uint64_t> stage_prefix_id(std::size_t index) const {
    return detail::read<std::uint64_t>([&](std::uint64_t *out, klisp_error **error) {
      return klisp_pipe_get_stage_prefix_id(raw(), index, out, error);
    });
  }

  /// Checks that this pipe's expanded operator count does not exceed `max_operators`.
  result<void> check_operator_limit(std::size_t max_operators) const {
    klisp_error *error = nullptr;
    return detail::to_result(klisp_pipe_check_operator_limit(raw(), max_operators, &error), error);
  }
};

/// A yielded stream terminal operation (`klisp_pipe_terminal`). Copying adds a reference.
class PipeTerminal
    : public detail::handle_owner<
          PipeTerminal, detail::shared_handle<klisp_pipe_terminal, klisp_pipe_terminal_free,
                                              klisp_pipe_terminal_clone>> {
 public:
  using handle_owner::release;

  PipeTerminal() noexcept = default;

  PipeTerminalKind kind() const noexcept {
    return static_cast<PipeTerminalKind>(klisp_pipe_terminal_get_kind(raw()));
  }

  result<Pipe> pipe() const {
    return detail::make<Pipe>([&](klisp_pipe **out, klisp_error **error) {
      return klisp_pipe_terminal_get_pipe(raw(), out, error);
    });
  }

  result<Value> init() const {
    return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_pipe_terminal_get_init(raw(), out, error);
    });
  }

  result<Func> func() const {
    return detail::make<Func>([&](klisp_func **out, klisp_error **error) {
      return klisp_pipe_terminal_get_func(raw(), out, error);
    });
  }
};

/// A yielded pipe terminal with its journal index.
struct IndexedPipe {
  std::size_t index = 0;
  PipeTerminal terminal;
};

/// What a step produced.
enum class StepKind : std::int32_t {
  Invalid = KLISP_STEP_KIND_INVALID,
  /// The function finished; `value` holds its result.
  Done = KLISP_STEP_KIND_DONE,
  /// A `step` or `step_cached` waits on the one `command`.
  Command = KLISP_STEP_KIND_COMMAND,
  /// A `step` or `step_cached` waits on the one `pipe` terminal.
  Pipe = KLISP_STEP_KIND_PIPE,
  /// An outcome this header does not name, from a newer klisp.
  Unknown = KLISP_STEP_KIND_UNKNOWN,
};

/// An io command a function issued: its name and arguments.
struct Command {
  std::string name;
  std::vector<Value> args;
};

/// A command with its journal index: the position its entry takes when the
/// host pushes it.
struct IndexedCommand {
  std::size_t index = 0;
  Command command;
};

/// What one `step` or `step_cached` produced, copied out of the C outcome.
struct StepResult {
  StepKind kind = StepKind::Invalid;
  /// Set when `kind` is `StepKind::Done`.
  std::optional<Value> value;
  /// Set when `kind` is `StepKind::Command`.
  std::optional<IndexedCommand> command;
  /// Set when `kind` is `StepKind::Pipe`.
  std::optional<IndexedPipe> pipe;
};

/// The result of one `step` or `step_cached` and the fuel it used (0 when
/// refused before running), to add to the chain's `fuel_spent`.
struct [[nodiscard]] StepOutcome {
  ::klisp::result<StepResult> result;
  std::uint64_t fuel_used = 0;
};

namespace detail {

/// Reads one indexed command through C accessors bound to its outcome.
template <class Index, class Name, class Count, class Arg>
result<IndexedCommand> read_indexed(Index &&index_of, Name &&name_of, Count &&count_of,
                                    Arg &&arg_of) {
  result<std::size_t> index = read<std::size_t>(index_of);
  if (!index) {
    return unexpected<Error>(std::move(index).error());
  }
  result<std::string_view> name = read_text(name_of);
  if (!name) {
    return unexpected<Error>(std::move(name).error());
  }
  result<std::size_t> count = read<std::size_t>(count_of);
  if (!count) {
    return unexpected<Error>(std::move(count).error());
  }
  IndexedCommand indexed{*index, Command{std::string(*name), {}}};
  indexed.command.args.reserve(*count);
  for (std::size_t i = 0; i < *count; ++i) {
    result<Value> arg = make<Value>(
        [&](klisp_value **out, klisp_error **error) { return arg_of(i, out, error); });
    if (!arg) {
      return unexpected<Error>(std::move(arg).error());
    }
    indexed.command.args.push_back(std::move(arg).value());
  }
  return indexed;
}

inline result<StepResult> read_step(klisp_step_outcome *raw) {
  unique_handle<klisp_step_outcome, klisp_step_outcome_free> owned(raw);
  const klisp_step_outcome *outcome = owned.get();
  StepResult step;
  step.kind = static_cast<StepKind>(klisp_step_outcome_get_kind(outcome));
  if (step.kind == StepKind::Done) {
    result<Value> value = make<Value>([&](klisp_value **out, klisp_error **error) {
      return klisp_step_outcome_get_value(outcome, out, error);
    });
    if (!value) {
      return unexpected<Error>(std::move(value).error());
    }
    step.value = std::move(value).value();
  } else if (step.kind == StepKind::Command) {
    result<IndexedCommand> command = read_indexed(
        [&](std::size_t *out, klisp_error **error) {
          return klisp_step_outcome_get_command_index(outcome, out, error);
        },
        [&](const char **text, std::size_t *len, klisp_error **error) {
          return klisp_step_outcome_get_command_name(outcome, text, len, error);
        },
        [&](std::size_t *out, klisp_error **error) {
          return klisp_step_outcome_get_command_arg_count(outcome, out, error);
        },
        [&](std::size_t arg, klisp_value **out, klisp_error **error) {
          return klisp_step_outcome_get_command_arg(outcome, arg, out, error);
        });
    if (!command) {
      return unexpected<Error>(std::move(command).error());
    }
    step.command = std::move(command).value();
  }
  else if (step.kind == StepKind::Pipe) {
    result<std::size_t> index = read<std::size_t>([&](std::size_t *out, klisp_error **error) {
      return klisp_step_outcome_get_pipe_index(outcome, out, error);
    });
    if (!index) {
      return unexpected<Error>(std::move(index).error());
    }
    result<PipeTerminal> terminal =
        make<PipeTerminal>([&](klisp_pipe_terminal **out, klisp_error **error) {
          return klisp_step_outcome_get_pipe_terminal(outcome, out, error);
        });
    if (!terminal) {
      return unexpected<Error>(std::move(terminal).error());
    }
    step.pipe = IndexedPipe{*index, std::move(terminal).value()};
  }
  return step;
}

/// Runs `call(&out, &fuel_used, &error)` for a C step function and reads its
/// outcome handle with `read`.
template <class Outcome, class Raw, class Call, class Read>
Outcome run_step(Call &&call, Read &&read) {
  Raw *out = nullptr;
  std::uint64_t fuel_used = 0;
  klisp_error *error = nullptr;
  klisp_status status = call(&out, &fuel_used, &error);
  if (status != KLISP_STATUS_OK) {
    return Outcome{failure(status, error), fuel_used};
  }
  return Outcome{read(out), fuel_used};
}

}

inline StepOutcome CompiledFn::step(const std::vector<Value> &args, const Journal &journal,
                                    const Limits &limits, std::uint64_t fuel_spent) const {
  auto handles = detail::raws(args);
  return detail::run_step<StepOutcome, klisp_step_outcome>(
      [&](klisp_step_outcome **out, std::uint64_t *fuel_used, klisp_error **error) {
        return klisp_compiled_fn_step(raw(), handles.data(), handles.size(), journal.raw(),
                                      limits.raw(), fuel_spent, out, fuel_used, error);
      },
      detail::read_step);
}

inline StepOutcome CompiledFn::step_cached(const std::vector<Value> &args, const Journal &journal,
                                           IoCache &cache, const Limits &limits,
                                           std::uint64_t fuel_spent) const {
  auto handles = detail::raws(args);
  return detail::run_step<StepOutcome, klisp_step_outcome>(
      [&](klisp_step_outcome **out, std::uint64_t *fuel_used, klisp_error **error) {
        return klisp_compiled_fn_step_cached(raw(), handles.data(), handles.size(), journal.raw(),
                                             cache.raw(), limits.raw(), fuel_spent, out,
                                             fuel_used, error);
      },
      detail::read_step);
}

inline result<Value> Value::pipe(const Pipe &pipe) {
  return detail::make<Value>([&](klisp_value **out, klisp_error **error) {
    return klisp_value_new_pipe(pipe.raw(), out, error);
  });
}

inline result<Pipe> Value::as_pipe() const {
  return detail::make<Pipe>([&](klisp_pipe **out, klisp_error **error) {
    return klisp_value_get_pipe(raw(), out, error);
  });
}

inline result<bool> CompiledFn::func_has_effects(const Func &func) const {
  return detail::read<bool>([&](bool *out, klisp_error **error) {
    return klisp_compiled_fn_func_has_effects(raw(), func.raw(), out, error);
  });
}

inline CallOutcome CompiledFn::apply_func(const Func &func, const std::vector<Value> &args,
                                          const Limits &limits) const {
  auto handles = detail::raws(args);
  klisp_value *out = nullptr;
  std::uint64_t fuel_used = 0;
  klisp_error *error = nullptr;
  klisp_status status = klisp_compiled_fn_apply_func(raw(), func.raw(), handles.data(),
                                                     handles.size(), limits.raw(), &out,
                                                     &fuel_used, &error);
  if (status != KLISP_STATUS_OK) {
    return CallOutcome{detail::failure(status, error), fuel_used};
  }
  return CallOutcome{Value::adopt(out), fuel_used};
}

inline StepOutcome CompiledFn::step_func(const Func &func, const std::vector<Value> &args,
                                         const Journal &journal, const Limits &limits,
                                         std::uint64_t fuel_spent) const {
  auto handles = detail::raws(args);
  return detail::run_step<StepOutcome, klisp_step_outcome>(
      [&](klisp_step_outcome **out, std::uint64_t *fuel_used, klisp_error **error) {
        return klisp_compiled_fn_step_func(raw(), func.raw(), handles.data(), handles.size(),
                                           journal.raw(), limits.raw(), fuel_spent, out, fuel_used,
                                           error);
      },
      detail::read_step);
}

inline result<void> Journal::push_pipe(const PipeTerminal &terminal, const Value &value) {
  klisp_error *error = nullptr;
  return detail::to_result(klisp_journal_push_pipe(raw(), terminal.raw(), value.raw(), &error),
                           error);
}

inline result<void> Journal::push_pipe_failed(const PipeTerminal &terminal, const Value &failed) {
  klisp_error *error = nullptr;
  return detail::to_result(
      klisp_journal_push_pipe_failed(raw(), terminal.raw(), failed.raw(), &error), error);
}

}

#endif /* KLISP_HPP */
