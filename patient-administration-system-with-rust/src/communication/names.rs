//! A person's name as a message template reads it (FR-249). The rule is in the domain crate; its tests render
//! with the template engine, which that crate does not have, so they are here.

pub use patient_administration_system_domain::communication::names::{
    PersonName, all_given, for_templates, main, read, usual,
};

#[cfg(test)]
mod tests {
    use super::for_templates;
    use serde_json::json;

    fn greet(name: serde_json::Value) -> String {
        let mut ctx = tera::Context::new();
        ctx.insert(
            "patient",
            &for_templates(&json!({ "name": name, "id": "p1" })),
        );
        tera::Tera::one_off(
            r#"Hello {{ patient.name.given | default(value="") }}, ({{ patient.name.text }})"#,
            &ctx,
            false,
        )
        .unwrap()
    }

    #[test]
    fn test_a_template_greets_a_person_by_name_whatever_shape_the_record_has() {
        // The shape the upstream sends: a list of given names. It used to print the list.
        assert_eq!(
            greet(json!({ "given": ["Jane", "Q"], "family": "Doe" })),
            "Hello Jane, (Jane Q Doe)"
        );
        // A list of names: the first is used. It used to greet nobody.
        assert_eq!(
            greet(json!([{ "given": ["Siân"], "family": "Evans" }, { "given": ["Other"] }])),
            "Hello Siân, (Siân Evans)"
        );
        // A person who goes by their middle name is greeted by it; their whole name is unchanged (FR-283).
        assert_eq!(
            greet(json!([
                { "use": "official", "given": ["Jane", "Marie"], "family": "Doe" },
                { "use": "usual", "given": ["Marie"], "family": "Doe" }
            ])),
            "Hello Marie, (Jane Marie Doe)"
        );
        // One string, as before.
        assert_eq!(
            greet(json!({ "given": "Ada", "family": "Lovelace" })),
            "Hello Ada, (Ada Lovelace)"
        );
        // A name held only as text, or that is itself a string: the person is greeted by it.
        assert_eq!(greet(json!({ "text": " Björk " })), "Hello Björk, (Björk)");
        assert_eq!(greet(json!("毛泽东")), "Hello 毛泽东, (毛泽东)");
        // A family name alone is not used as a greeting.
        assert_eq!(greet(json!({ "family": "Davies" })), "Hello , (Davies)");
        // The name's own text wins as the whole name.
        assert_eq!(
            greet(json!({ "text": "Dr J. Doe", "given": ["Jane"], "family": "Doe" })),
            "Hello Jane, (Dr J. Doe)"
        );
        // Nothing usable still renders.
        assert_eq!(
            greet(json!({ "given": [7, ""], "family": null })),
            "Hello , ()"
        );
        assert_eq!(greet(json!(null)), "Hello , ()");
    }

    #[test]
    fn test_the_rest_of_the_record_and_of_the_name_is_kept() {
        let p = for_templates(
            &json!({ "id": "p1", "birth_date": "1990-01-02", "name": { "given": ["Jane"], "use": "official" } }),
        );
        assert_eq!(p["id"], "p1");
        assert_eq!(p["birth_date"], "1990-01-02");
        assert_eq!(p["name"]["use"], "official");
        assert_eq!(p["name"]["given_names"], json!(["Jane"]));
        // Not an object: handed back as it came.
        assert_eq!(for_templates(&json!("x")), json!("x"));
    }
}
