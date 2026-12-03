use ai_toolset::schema::generate_validated_input_schema;

mod contacts;

use super::{
    CreateCompany, CreateContact, EditContact, GetContact, SearchContacts, SetCrmDefaultStages,
    crm_error,
};
use crate::domain::model::CrmError;

#[test]
fn create_tools_have_valid_schemas() {
    let company = generate_validated_input_schema::<CreateCompany>().expect("valid schema");
    assert_eq!(company.name, "CreateCompany");
    let contact = generate_validated_input_schema::<CreateContact>().expect("valid schema");
    assert_eq!(contact.name, "CreateContact");
    for (name, schema) in [
        (
            "GetContact",
            generate_validated_input_schema::<GetContact>().expect("valid schema"),
        ),
        (
            "SearchContacts",
            generate_validated_input_schema::<SearchContacts>().expect("valid schema"),
        ),
        (
            "EditContact",
            generate_validated_input_schema::<EditContact>().expect("valid schema"),
        ),
    ] {
        assert_eq!(schema.name, name);
        assert!(
            schema.description.len() < 400,
            "{name} description is {} characters",
            schema.description.len()
        );
    }
    let stages = generate_validated_input_schema::<SetCrmDefaultStages>().expect("valid schema");
    assert_eq!(stages.name, "SetCrmDefaultStages");
}

#[test]
fn creation_conflicts_explain_what_to_change() {
    for (error, expected) in [
        (CrmError::CompanyAlreadyExistsForTeam, "already tracks"),
        (
            CrmError::ContactAlreadyExistsForCompany,
            "already has a contact",
        ),
        (CrmError::CrmDisabledForTeam, "turned off"),
    ] {
        let description = crm_error(error).description;
        assert!(description.contains(expected), "{description}");
    }
}
