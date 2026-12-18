//! `Promise` builtin.
//!
//! A Promise object stores its state in the object's internal
//! Promise slot: pending/fulfilled/rejected, the settled value,
//! and registered reactions. Settling enqueues one microtask job
//! per reaction, so handlers never run synchronously — they run
//! when the interpreter drains its queue at the end of the
//! current script (see `Interpreter::drain_microtasks`).
//! Resolution assimilates thenables (including other Promises)
//! by attaching resolving functions to them.

use crate::error::VortexError;
use crate::value::object::{JsObject, PromiseReaction, PromiseState, PromiseStatus};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, FlowError, Interpreter, Job};
use std::cell::RefCell;
use std::rc::Rc;

fn type_error(message: impl Into<String>) -> FlowError {
    FlowError::Engine(VortexError::TypeError(message.into()))
}

/// The object that owns the Promise state for a value, unwrapping
/// Proxies of promises. `None` when the value is not a Promise.
pub(crate) fn promise_owner(obj: &JsObject) -> Option<JsObject> {
    if obj.has_promise_state() {
        return Some(obj.clone());
    }
    match obj.proxy() {
        Some(slot) => match slot.target.as_object() {
            Some(target) => promise_owner(target),
            None => None,
        },
        None => None,
    }
}

/// Whether the value is one of this engine's Promises.
pub(crate) fn is_promise(value: &JsValue) -> bool {
    match value.as_object() {
        Some(obj) => promise_owner(obj).is_some(),
        None => false,
    }
}

/// The settled outcome of a Promise, if settled.
pub(crate) fn settled_promise_value(value: &JsValue) -> Option<(bool, JsValue)> {
    let obj = value.as_object()?;
    let owner = promise_owner(obj)?;
    owner.with_promise(|state| match &state.status {
        PromiseStatus::Fulfilled => Some((true, state.value.clone().unwrap_or(JsValue::Undefined))),
        PromiseStatus::Rejected => Some((false, state.value.clone().unwrap_or(JsValue::Undefined))),
        PromiseStatus::Pending => None,
    })?
}

/// Create a pending Promise object linked to `Promise.prototype`.
pub(crate) fn create_promise(interp: &mut Interpreter) -> JsValue {
    let obj = JsObject::with_prototype("Promise", Some(interp.ctor_prototype("Promise")));
    obj.set_promise_state(PromiseState::pending());
    JsValue::Object(obj)
}

/// The resolving functions for a Promise: calling resolve
/// assimilates thenables; calling reject settles as rejected.
/// Both only act while the promise is still pending.
pub(crate) fn make_resolving_functions(
    interp: &mut Interpreter,
    promise: &JsValue,
) -> (JsValue, JsValue) {
    let promise_for_resolve = promise.clone();
    let resolve = interp.make_native("resolve", 1, move |interp, _this, args, _is_new| {
        let value = first_arg(&args);
        resolve_promise(interp, &promise_for_resolve, value);
        Ok(JsValue::Undefined)
    });
    let promise_for_reject = promise.clone();
    let reject = interp.make_native("reject", 1, move |interp, _this, args, _is_new| {
        let reason = first_arg(&args);
        reject_promise(interp, &promise_for_reject, &reason);
        Ok(JsValue::Undefined)
    });
    (resolve, reject)
}

/// Wrap an arbitrary value as a Promise (itself if it already is
/// one), assimilating thenables.
pub(crate) fn wrap_as_promise(interp: &mut Interpreter, value: &JsValue) -> JsValue {
    if is_promise(value) {
        return value.clone();
    }
    let promise = create_promise(interp);
    resolve_promise(interp, &promise, value.clone());
    promise
}

fn settle(interp: &mut Interpreter, promise: &JsValue, fulfilled: bool, value: JsValue) {
    let Some(obj) = promise.as_object().cloned() else {
        return;
    };
    let Some(owner) = promise_owner(&obj) else {
        return;
    };
    let outcome = owner.with_promise(|state| {
        if !matches!(state.status, PromiseStatus::Pending) {
            return (false, Vec::new());
        }
        state.status = if fulfilled {
            PromiseStatus::Fulfilled
        } else {
            PromiseStatus::Rejected
        };
        state.value = Some(value.clone());
        (true, std::mem::take(&mut state.reactions))
    });
    let Some((true, reactions)) = outcome else {
        return;
    };
    for reaction in reactions {
        match reaction {
            PromiseReaction::Standard { .. } => {
                interp.enqueue_job(Job::PromiseReaction {
                    reaction,
                    fulfilled,
                    value: value.clone(),
                });
            }
            PromiseReaction::AsyncResume(state) => {
                let index = state.borrow().await_index;
                state.borrow_mut().pending = Some((
                    index,
                    if fulfilled {
                        Ok(value.clone())
                    } else {
                        Err(value.clone())
                    },
                ));
                interp.enqueue_job(Job::AsyncResume(state));
            }
        }
    }
}

/// Fulfil a promise with a value, assimilating thenables.
pub(crate) fn resolve_promise(interp: &mut Interpreter, promise: &JsValue, value: JsValue) {
    let Some(obj) = promise.as_object().cloned() else {
        return;
    };
    let Some(owner) = promise_owner(&obj) else {
        return;
    };
    let is_pending = owner
        .with_promise(|state| matches!(state.status, PromiseStatus::Pending))
        .unwrap_or(false);
    if !is_pending {
        return;
    }
    let same_promise = match value.as_object() {
        Some(v) => promise_owner(v)
            .map(|o| o.same_object(&owner))
            .unwrap_or(false),
        None => false,
    };
    if same_promise {
        reject_promise(
            interp,
            promise,
            &interp.make_error(
                "TypeError",
                "Chaining cycle detected for promise".to_string(),
            ),
        );
        return;
    }
    if is_promise(&value) {
        match settled_promise_value(&value) {
            Some((fulfilled, settled)) => {
                settle(interp, promise, fulfilled, settled);
            }
            None => {
                // Attach this promise's resolving functions to
                // the pending inner promise.
                let (resolve, reject) = make_resolving_functions(interp, promise);
                let handler = PromiseReaction::Standard {
                    on_fulfilled: Some(resolve.clone()),
                    on_rejected: Some(reject.clone()),
                    resolve,
                    reject,
                };
                if let Some(inner_obj) = value.as_object() {
                    if let Some(inner_owner) = promise_owner(inner_obj) {
                        inner_owner.with_promise(|state| {
                            state.reactions.push(handler);
                        });
                    }
                }
            }
        }
        return;
    }
    if value.is_object() {
        let then_value = match interp.get_property(&value, "then") {
            Ok(then) => then,
            Err(error) => {
                let reason = interp.thrown_value(&error);
                reject_promise(interp, promise, &reason);
                return;
            }
        };
        if interp.is_callable(&then_value) {
            let (resolve, reject) = make_resolving_functions(interp, promise);
            let call_result = interp.call_value(then_value, value.clone(), vec![resolve, reject]);
            if let Err(error) = call_result {
                let reason = interp.thrown_value(&error);
                reject_promise(interp, promise, &reason);
            }
            return;
        }
    }
    settle(interp, promise, true, value);
}

/// Reject a promise with a reason.
pub(crate) fn reject_promise(interp: &mut Interpreter, promise: &JsValue, reason: &JsValue) {
    settle(interp, promise, false, reason.clone());
}

fn then_impl(
    interp: &mut Interpreter,
    this: &JsValue,
    on_fulfilled: JsValue,
    on_rejected: JsValue,
) -> Result<JsValue, FlowError> {
    let Some(obj) = this.as_object().cloned() else {
        return Err(type_error(
            "Promise.prototype.then called on incompatible receiver",
        ));
    };
    let Some(owner) = promise_owner(&obj) else {
        return Err(type_error(
            "Promise.prototype.then called on incompatible receiver",
        ));
    };
    let derived = create_promise(interp);
    let (resolve, reject) = make_resolving_functions(interp, &derived);
    let reaction = PromiseReaction::Standard {
        on_fulfilled: if interp.is_callable(&on_fulfilled) {
            Some(on_fulfilled)
        } else {
            None
        },
        on_rejected: if interp.is_callable(&on_rejected) {
            Some(on_rejected)
        } else {
            None
        },
        resolve,
        reject,
    };
    let settled = owner.with_promise(|state| match &state.status {
        PromiseStatus::Pending => {
            state.reactions.push(reaction.clone());
            None
        }
        PromiseStatus::Fulfilled => Some((true, state.value.clone().unwrap_or(JsValue::Undefined))),
        PromiseStatus::Rejected => Some((false, state.value.clone().unwrap_or(JsValue::Undefined))),
    });
    if let Some(Some((fulfilled, value))) = settled {
        interp.enqueue_job(Job::PromiseReaction {
            reaction,
            fulfilled,
            value,
        });
    }
    Ok(derived)
}

fn define_fn(obj: &JsObject, name: &str, value: JsValue) {
    obj.define_descriptor(
        name,
        crate::value::object::PropDesc::data_attrs(value, true, false, true),
    );
}

/// Register `Promise`, its prototype methods and statics.
pub(crate) fn install(interp: &mut Interpreter) {
    let prototype_obj = JsObject::with_prototype("Promise", Some(interp.object_prototype_value()));
    let prototype_value = JsValue::Object(prototype_obj.clone());

    let ctor = interp.make_native("Promise", 1, |interp, _this, args, is_new| {
        if !is_new {
            return Err(type_error("Promise constructor requires 'new'"));
        }
        let executor = first_arg(&args);
        if !interp.is_callable(&executor) {
            return Err(type_error("Promise resolver is not a function"));
        }
        let promise = create_promise(interp);
        let (resolve, reject) = make_resolving_functions(interp, &promise);
        let result = interp.call_value(executor, JsValue::Undefined, vec![resolve, reject]);
        if let Err(error) = result {
            let reason = interp.thrown_value(&error);
            reject_promise(interp, &promise, &reason);
        }
        Ok(promise)
    });
    if let Some(obj) = ctor.as_object().cloned() {
        obj.define_descriptor(
            "prototype",
            crate::value::object::PropDesc::data_attrs(prototype_value.clone(), true, false, false),
        );
        prototype_obj.define_descriptor(
            "constructor",
            crate::value::object::PropDesc::data_attrs(ctor.clone(), true, false, true),
        );
    }
    interp.define_global("Promise", ctor.clone());
    let Some(ctor_obj) = ctor.as_object().cloned() else {
        return;
    };

    let then_fn = interp.make_native("then", 2, |interp, this, args, _is_new| {
        let on_fulfilled = args.first().cloned().unwrap_or(JsValue::Undefined);
        let on_rejected = args.get(1).cloned().unwrap_or(JsValue::Undefined);
        then_impl(interp, &this, on_fulfilled, on_rejected)
    });
    define_fn(&prototype_obj, "then", then_fn);

    let catch_fn = interp.make_native("catch", 1, |interp, this, args, _is_new| {
        then_impl(interp, &this, JsValue::Undefined, first_arg(&args))
    });
    define_fn(&prototype_obj, "catch", catch_fn);

    let finally_fn = interp.make_native("finally", 1, |interp, this, args, _is_new| {
        let on_finally = first_arg(&args);
        if !interp.is_callable(&on_finally) {
            return then_impl(interp, &this, JsValue::Undefined, JsValue::Undefined);
        }
        // Fulfilled path: run the callback, wait for any promise
        // it returns, then pass the original value through.
        let on_fulfilled = {
            let callback = on_finally.clone();
            interp.make_native("resolve", 1, move |interp, _t, args, _n| {
                let value = first_arg(&args);
                let result = interp.call_value(callback.clone(), JsValue::Undefined, Vec::new())?;
                if is_promise(&result) {
                    let value_for_then = value.clone();
                    let then_callback =
                        interp.make_native("then", 1, move |_interp, _t, _a, _n| {
                            Ok(value_for_then.clone())
                        });
                    let then_fn = get_then_fn(interp, &result)?;
                    let chained = interp.call_value(
                        then_fn,
                        result.clone(),
                        vec![then_callback, JsValue::Undefined],
                    )?;
                    return Ok(chained);
                }
                Ok(value)
            })
        };
        let on_rejected = {
            let callback = on_finally.clone();
            interp.make_native("reject", 1, move |interp, _t, args, _n| {
                let reason = first_arg(&args);
                let result = interp.call_value(callback.clone(), JsValue::Undefined, Vec::new())?;
                if is_promise(&result) {
                    let reason_for_then = reason.clone();
                    let then_callback =
                        interp.make_native("then", 1, move |_interp, _t, _a, _n| {
                            Err(FlowError::Throw(reason_for_then.clone()))
                        });
                    let then_fn = get_then_fn(interp, &result)?;
                    let chained = interp.call_value(
                        then_fn,
                        result.clone(),
                        vec![then_callback, JsValue::Undefined],
                    )?;
                    return Ok(chained);
                }
                Err(FlowError::Throw(reason))
            })
        };
        then_impl(interp, &this, on_fulfilled, on_rejected)
    });
    define_fn(&prototype_obj, "finally", finally_fn);

    let resolve_fn = interp.make_native("resolve", 1, |interp, _this, args, _is_new| {
        let value = first_arg(&args);
        Ok(wrap_as_promise(interp, &value))
    });
    define_fn(&ctor_obj, "resolve", resolve_fn);

    let reject_fn = interp.make_native("reject", 1, |interp, _this, args, _is_new| {
        let promise = create_promise(interp);
        reject_promise(interp, &promise, &first_arg(&args));
        Ok(promise)
    });
    define_fn(&ctor_obj, "reject", reject_fn);

    let all_fn = interp.make_native("all", 1, |interp, _this, args, _is_new| {
        promise_combinator(interp, &first_arg(&args), Combinator::All)
    });
    define_fn(&ctor_obj, "all", all_fn);

    let race_fn = interp.make_native("race", 1, |interp, _this, args, _is_new| {
        promise_combinator(interp, &first_arg(&args), Combinator::Race)
    });
    define_fn(&ctor_obj, "race", race_fn);

    let all_settled_fn = interp.make_native("allSettled", 1, |interp, _this, args, _is_new| {
        promise_combinator(interp, &first_arg(&args), Combinator::AllSettled)
    });
    define_fn(&ctor_obj, "allSettled", all_settled_fn);

    let any_fn = interp.make_native("any", 1, |interp, _this, args, _is_new| {
        promise_combinator(interp, &first_arg(&args), Combinator::Any)
    });
    define_fn(&ctor_obj, "any", any_fn);
}

fn get_then_fn(interp: &mut Interpreter, promise: &JsValue) -> Result<JsValue, FlowError> {
    let then = interp.get_property(promise, "then")?;
    if interp.is_callable(&then) {
        Ok(then)
    } else {
        Err(type_error("promise.then is not callable"))
    }
}

#[derive(Debug, Clone, Copy)]
enum Combinator {
    All,
    Race,
    AllSettled,
    Any,
}

fn promise_combinator(
    interp: &mut Interpreter,
    iterable: &JsValue,
    combinator: Combinator,
) -> Result<JsValue, FlowError> {
    let outer = create_promise(interp);
    let values = match interp.iterable_values(iterable) {
        Ok(values) => values,
        Err(error) => {
            let reason = interp.thrown_value(&error);
            reject_promise(interp, &outer, &reason);
            return Ok(outer);
        }
    };
    let (resolve, reject) = make_resolving_functions(interp, &outer);
    if values.is_empty() {
        match combinator {
            Combinator::All | Combinator::AllSettled => {
                let empty = interp.create_array(Vec::new());
                interp.call_value(resolve, JsValue::Undefined, vec![empty])?;
            }
            Combinator::Race => {
                // An empty race stays pending forever (spec).
            }
            Combinator::Any => {
                let errors = interp.create_array(Vec::new());
                let error_obj =
                    interp.make_error("AggregateError", "All promises were rejected".to_string());
                if let Some(obj) = error_obj.as_object().cloned() {
                    obj.define_descriptor(
                        "errors",
                        crate::value::object::PropDesc::data_attrs(errors, true, false, true),
                    );
                }
                interp.call_value(reject, JsValue::Undefined, vec![error_obj])?;
            }
        }
        return Ok(outer);
    }

    let shared = CombinatorShared {
        results: Rc::new(RefCell::new(vec![None; values.len()])),
        remaining: Rc::new(RefCell::new(values.len())),
        rejected_any: Rc::new(RefCell::new(vec![None; values.len()])),
        any_remaining: Rc::new(RefCell::new(values.len())),
        resolve: resolve.clone(),
        reject: reject.clone(),
    };

    for (index, item) in values.into_iter().enumerate() {
        let wrapped = wrap_as_promise(interp, &item);
        let on_fulfilled = make_combinator_handler(interp, combinator, index, true, shared.clone());
        let on_rejected = make_combinator_handler(interp, combinator, index, false, shared.clone());
        // Attach through our own then machinery (the derived
        // promise is consumed by settle-once semantics).
        then_impl(interp, &wrapped, on_fulfilled, on_rejected)?;
    }
    Ok(outer)
}

/// Shared state for one `Promise.all`-family combinator run.
#[derive(Clone)]
struct CombinatorShared {
    results: Rc<RefCell<Vec<Option<JsValue>>>>,
    remaining: Rc<RefCell<usize>>,
    rejected_any: Rc<RefCell<Vec<Option<JsValue>>>>,
    any_remaining: Rc<RefCell<usize>>,
    resolve: JsValue,
    reject: JsValue,
}

fn make_combinator_handler(
    interp: &mut Interpreter,
    combinator: Combinator,
    index: usize,
    fulfilled: bool,
    shared: CombinatorShared,
) -> JsValue {
    interp.make_native(
        if fulfilled {
            "onFulfilled"
        } else {
            "onRejected"
        },
        1,
        move |interp, _this, args, _is_new| {
            let results = shared.results.clone();
            let remaining = shared.remaining.clone();
            let rejected_any = shared.rejected_any.clone();
            let any_remaining = shared.any_remaining.clone();
            let resolve = shared.resolve.clone();
            let reject = shared.reject.clone();
            let outcome = first_arg(&args);
            match combinator {
                Combinator::All => {
                    if fulfilled {
                        results.borrow_mut()[index] = Some(outcome);
                        let mut left = remaining.borrow_mut();
                        *left -= 1;
                        if *left == 0 {
                            let values: Vec<JsValue> = results
                                .borrow()
                                .iter()
                                .map(|v| v.clone().unwrap_or(JsValue::Undefined))
                                .collect();
                            let array = interp.create_array(values);
                            interp.call_value(resolve.clone(), JsValue::Undefined, vec![array])?;
                        }
                    } else {
                        interp.call_value(reject.clone(), JsValue::Undefined, vec![outcome])?;
                    }
                }
                Combinator::Race => {
                    let settle_fn = if fulfilled { &resolve } else { &reject };
                    interp.call_value(settle_fn.clone(), JsValue::Undefined, vec![outcome])?;
                }
                Combinator::AllSettled => {
                    let record =
                        JsObject::with_prototype("Object", Some(interp.object_prototype_value()));
                    if fulfilled {
                        record.set("status", JsValue::String("fulfilled".into()));
                        record.set("value", outcome);
                    } else {
                        record.set("status", JsValue::String("rejected".into()));
                        record.set("reason", outcome);
                    }
                    results.borrow_mut()[index] = Some(JsValue::Object(record));
                    let mut left = remaining.borrow_mut();
                    *left -= 1;
                    if *left == 0 {
                        let values: Vec<JsValue> = results
                            .borrow()
                            .iter()
                            .map(|v| v.clone().unwrap_or(JsValue::Undefined))
                            .collect();
                        let array = interp.create_array(values);
                        interp.call_value(resolve.clone(), JsValue::Undefined, vec![array])?;
                    }
                }
                Combinator::Any => {
                    if fulfilled {
                        interp.call_value(resolve.clone(), JsValue::Undefined, vec![outcome])?;
                    } else {
                        rejected_any.borrow_mut()[index] = Some(outcome);
                        let mut left = any_remaining.borrow_mut();
                        *left -= 1;
                        if *left == 0 {
                            let errors: Vec<JsValue> = rejected_any
                                .borrow()
                                .iter()
                                .map(|v| v.clone().unwrap_or(JsValue::Undefined))
                                .collect();
                            let errors_array = interp.create_array(errors);
                            let error_obj = interp.make_error(
                                "AggregateError",
                                "All promises were rejected".to_string(),
                            );
                            if let Some(obj) = error_obj.as_object().cloned() {
                                obj.define_descriptor(
                                    "errors",
                                    crate::value::object::PropDesc::data_attrs(
                                        errors_array,
                                        true,
                                        false,
                                        true,
                                    ),
                                );
                            }
                            interp.call_value(
                                reject.clone(),
                                JsValue::Undefined,
                                vec![error_obj],
                            )?;
                        }
                    }
                }
            }
            Ok(JsValue::Undefined)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_promise_then_ordering() {
        let result = crate::vortex_eval(
            "var order = ''; \
             Promise.resolve(1).then(function (v) { order = order + v; }); \
             order = order + 's'; order",
        )
        .expect("promise script");
        // Synchronous code runs first; the handler runs when the
        // microtask queue drains at script end, after the
        // script's completion value was taken — so the script
        // value is 's' (the handler's effect is observed only by
        // a later execute on the same runtime; see the ordering
        // test through Vortex below).
        assert_eq!(result, JsValue::String("s".to_string()));
    }

    #[test]
    fn test_promise_all_via_runtime() {
        let mut vortex = crate::runtime::Vortex::new();
        vortex.init().expect("init");
        vortex
            .execute(
                "var seen = 0; \
                 Promise.all([Promise.resolve(1), Promise.resolve(2)]).then(function (vs) { seen = vs[0] + vs[1]; });",
            )
            .expect("script");
        let result = vortex.execute("seen").expect("readback");
        assert_eq!(result, JsValue::Number(3.0));
    }
}
