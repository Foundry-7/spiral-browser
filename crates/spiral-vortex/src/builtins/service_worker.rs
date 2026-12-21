//! `navigator.serviceWorker` surface (M3-03).
//!
//! Registration itself is a browser-process act (fetch the
//! script under its egress policy, spawn and lifecycle the
//! worker thread), so the engine installs only the JS-facing
//! container object: `register(scriptURL, options?)` returns
//! a promise settled by the host hook the browser installed
//! via [`crate::Vortex::set_service_worker_hook`]. With no
//! hook installed (one-shot evals, tests), `register`
//! rejects with a `TypeError` — the context has no service
//! worker support, mirroring insecure-context behaviour.
//!
//! Installing this also registers the `navigator` global
//! from the M2-12 builder (`create_navigator_object`), whose
//! registration was pending the `install_globals` task.

use crate::builtins::navigator::create_navigator_object;
use crate::builtins::promise::{create_promise, reject_promise, resolve_promise};
use crate::value::JsValue;
use crate::vm::interpreter::{first_arg, Interpreter};

/// Install the `navigator` global (if absent) and its
/// `serviceWorker` container. Called from
/// `Interpreter::install_globals`.
pub(crate) fn install(interp: &mut Interpreter) {
    let navigator = match interp.global_value("navigator") {
        Some(existing) => existing,
        None => {
            let created = JsValue::Object(create_navigator_object(&[]));
            interp.define_global("navigator", created.clone());
            created
        }
    };

    let register = interp.make_native("register", 2, |interp, _this, args, _is_new| {
        let script_url = interp.to_js_string(&first_arg(&args))?;
        let mut scope: Option<String> = None;
        if let Some(options) = args.get(1) {
            if let Ok(scope_value) = interp.get_property(options, "scope") {
                if let Ok(text) = interp.to_js_string(&scope_value) {
                    if !text.is_empty() {
                        scope = Some(text);
                    }
                }
            }
        }
        let promise = create_promise(interp);
        let hook = interp.service_worker_hook.clone();
        match hook {
            Some(hook) => match hook(&script_url, scope.as_deref()) {
                Ok(registered_scope) => {
                    let registration = make_registration(interp, &registered_scope, &script_url);
                    resolve_promise(interp, &promise, registration);
                }
                Err(message) => {
                    let error = interp.make_error("TypeError", message);
                    reject_promise(interp, &promise, &error);
                }
            },
            None => {
                let error = interp.make_error(
                    "TypeError",
                    "navigator.serviceWorker is not available in this context".to_string(),
                );
                reject_promise(interp, &promise, &error);
            }
        }
        Ok(promise)
    });

    let container = interp.create_object("ServiceWorkerContainer", None);
    if let Some(obj) = container.as_object() {
        obj.set("register", register);
    }
    if let Some(nav_obj) = navigator.as_object() {
        nav_obj.set("serviceWorker", container);
    }
}

fn make_registration(interp: &Interpreter, scope: &str, script_url: &str) -> JsValue {
    let registration = interp.create_object("ServiceWorkerRegistration", None);
    let active = interp.create_object("ServiceWorker", None);
    if let Some(obj) = active.as_object() {
        obj.set("state", JsValue::String("activated".to_string()));
        obj.set("scriptURL", JsValue::String(script_url.to_string()));
    }
    if let Some(obj) = registration.as_object() {
        obj.set("scope", JsValue::String(scope.to_string()));
        obj.set("scriptURL", JsValue::String(script_url.to_string()));
        obj.set("active", active);
    }
    registration
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::ServiceWorkerHook;
    use std::sync::Arc;

    fn eval(source: &str) -> JsValue {
        let mut interp = Interpreter::new();
        let program = crate::parser::parse(&crate::lexer::lex(source)).expect("parse");
        interp.run(&program).expect("run")
    }

    #[test]
    fn register_without_hook_rejects() {
        let value = eval(
            "let caught = ''; \
             navigator.serviceWorker.register('https://x.test/sw.js')\
               .catch((e) => { caught = String(e); }); \
             caught",
        );
        // The catch runs as a microtask during run()'s drain,
        // after the completion value is taken — read the
        // global back instead.
        let mut interp = Interpreter::new();
        let program = crate::parser::parse(&crate::lexer::lex(
            "globalThis.__caught = ''; \
             navigator.serviceWorker.register('https://x.test/sw.js')\
               .catch((e) => { globalThis.__caught = e.name; });",
        ))
        .expect("parse");
        interp.run(&program).expect("run");
        let read =
            crate::parser::parse(&crate::lexer::lex("globalThis.__caught")).expect("parse read");
        let caught = interp.run(&read).expect("read");
        assert!(
            matches!(&caught, JsValue::String(s) if s.contains("TypeError")),
            "{caught:?} {value:?}"
        );
    }

    #[test]
    fn register_with_hook_resolves_registration() {
        let mut interp = Interpreter::new();
        let hook: ServiceWorkerHook = Arc::new(|_script_url: &str, scope: Option<&str>| {
            Ok(scope
                .map(str::to_string)
                .unwrap_or_else(|| "https://x.test/".to_string()))
        });
        interp.service_worker_hook = Some(hook);
        let program = crate::parser::parse(&crate::lexer::lex(
            "globalThis.__scope = ''; \
             navigator.serviceWorker.register('https://x.test/sw.js')\
               .then((r) => { globalThis.__scope = r.scope + '|' + r.active.state; });",
        ))
        .expect("parse");
        interp.run(&program).expect("run");
        let read =
            crate::parser::parse(&crate::lexer::lex("globalThis.__scope")).expect("parse read");
        assert_eq!(
            interp.run(&read).expect("read"),
            JsValue::String("https://x.test/|activated".to_string())
        );
    }

    #[test]
    fn navigator_global_has_language_and_service_worker() {
        let value = eval("navigator.language + '|' + typeof navigator.serviceWorker.register");
        assert_eq!(value, JsValue::String("en-AU|function".to_string()));
    }
}
