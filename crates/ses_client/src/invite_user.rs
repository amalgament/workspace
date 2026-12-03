use brand::Brand;

pub(crate) fn invite_user_subject(brand: &Brand) -> String {
    format!("Invitation to {}", brand.name)
}

/// Builds the user invite message
pub(crate) fn build_user_invite_message(brand: &Brand, org_name: &str) -> String {
    let result = brand.fill_html(include_str!("../templates/invite_user.html"));
    result.replace("{ORG_NAME}", &html_escape::encode_text(org_name))
}

#[cfg(test)]
mod test;
