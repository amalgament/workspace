use super::*;

#[test]
fn accepts_vendor_slash_name() {
    for id in [
        "openai/gpt-5.6",
        "anthropic/claude-haiku-4.5",
        "meta-llama/llama-4-scout:free",
        "~anthropic/claude-sonnet-latest",
        "a/b/c",
    ] {
        assert_eq!(OpenRouterModelId::new(id).unwrap().as_str(), id);
    }
    assert_eq!(
        OpenRouterModelId::new("openai/gpt-5.6").unwrap().vendor(),
        "openai"
    );
}

#[test]
fn refuses_anything_else() {
    let long = format!("v/{}", "x".repeat(MAX_LEN));
    for id in [
        "",
        "gpt-5.6",
        "/gpt",
        "openai/",
        "open ai/gpt",
        "openai/gpt\n",
        "openai/gpt?x=1",
        "openai/gpt#frag",
        "openai/gpt%2F",
        long.as_str(),
    ] {
        assert_eq!(OpenRouterModelId::new(id), Err(InvalidModelId), "{id:?}");
    }
}
