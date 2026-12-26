//! `navigator` object builder (M2-12): `language` / `languages`.
//!
//! The snapshot shape matches the other DOM builders in
//! [`crate::builtins::dom`]: a plain `Navigator` object whose
//! `languages` property is a frozen array of BCP 47 tags
//! (non-writable, non-configurable indices and `length`, and
//! non-extensible) and whose `language` is the first of them. The engine has no
//! user-locale source yet, so the default preference list is
//! `["en-AU"]` ([`DEFAULT_LANGUAGES`]) — Australian English per
//! this project's convention — overridable by any future locale
//! wiring without shape changes. Registered as the
//! `navigator` global by `Interpreter::install_globals`
//! (M3-09).
//!
//! Element `lang` / `dir` reflection lives with the element
//! builder in [`crate::builtins::dom`] (reading the attributes
//! directly, since `spiral-dom` reflection methods are owned by
//! a later DOM task).

use crate::value::object::JsObject;
use crate::value::JsValue;

/// Default user language preference: Australian English.
pub const DEFAULT_LANGUAGES: &[&str] = &["en-AU"];

/// Build a `Navigator` snapshot object from `languages`
/// (first entry is `language`; empty input falls back to
/// [`DEFAULT_LANGUAGES`]).
pub fn create_navigator_object(languages: &[&str]) -> JsObject {
    let effective: Vec<&str> = if languages.is_empty() {
        DEFAULT_LANGUAGES.to_vec()
    } else {
        languages.to_vec()
    };
    let obj = JsObject::new("Navigator");
    obj.set(
        "language",
        JsValue::String(effective.first().copied().unwrap_or("en-AU").to_string()),
    );
    let list = JsObject::new("Array");
    for (index, tag) in effective.iter().enumerate() {
        list.define_descriptor(
            &index.to_string(),
            crate::value::object::PropDesc::data_attrs(
                JsValue::String((*tag).to_string()),
                false,
                true,
                false,
            ),
        );
    }
    list.define_descriptor(
        "length",
        crate::value::object::PropDesc::data_attrs(
            JsValue::Number(effective.len() as f64),
            false,
            false,
            false,
        ),
    );
    list.set_extensible(false);
    obj.set("languages", JsValue::Object(list));
    obj
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prop(obj: &JsObject, key: &str) -> JsValue {
        obj.get(key).expect("property present")
    }

    #[test]
    fn navigator_defaults_to_en_au() {
        let nav = create_navigator_object(&[]);
        assert_eq!(nav.class(), "Navigator");
        assert_eq!(prop(&nav, "language"), JsValue::String("en-AU".to_string()));
        let JsValue::Object(languages) = prop(&nav, "languages") else {
            panic!("languages must be an object");
        };
        assert_eq!(prop(&languages, "length"), JsValue::Number(1.0));
        assert_eq!(prop(&languages, "0"), JsValue::String("en-AU".to_string()));
        // The array is frozen: writable/configurable attributes
        // are off and the object is non-extensible.
        let length_desc = languages
            .own_descriptor("length")
            .expect("length descriptor");
        assert!(!length_desc.is_writable());
        assert!(!length_desc.is_configurable());
        let index_desc = languages.own_descriptor("0").expect("index descriptor");
        assert!(!index_desc.is_writable());
        assert!(!index_desc.is_configurable());
        assert!(!languages.is_extensible());
    }

    #[test]
    fn navigator_honours_supplied_languages() {
        let nav = create_navigator_object(&["fr-FR", "en-AU", "de"]);
        assert_eq!(prop(&nav, "language"), JsValue::String("fr-FR".to_string()));
        let JsValue::Object(languages) = prop(&nav, "languages") else {
            panic!("languages must be an object");
        };
        assert_eq!(prop(&languages, "length"), JsValue::Number(3.0));
        assert_eq!(prop(&languages, "2"), JsValue::String("de".to_string()));
    }
}
