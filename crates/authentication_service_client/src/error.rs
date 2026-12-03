#[derive(thiserror::Error, Debug, serde::Serialize)]
#[serde(tag = "type")]
pub enum AuthServiceClientError {
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden")]
    Forbidden,
    /// The platform refused for money: no credit, or a spend limit reached.
    #[error("payment required: {details}")]
    PaymentRequired { details: String },
    /// The platform refused a valid request it will not accept, such as a
    /// hold past a message's attempt limit.
    #[error("unprocessable: {details}")]
    Unprocessable { details: String },
    #[error("not found")]
    NotFound,
    #[error("conflict")]
    Conflict,
    #[error("internal server error: {details}")]
    InternalServerError { details: String },
    #[error("unable to build request: {details}")]
    RequestBuildError { details: String },
    #[error("{}", .0.message)]
    Generic(GenericErrorResponse),
}

#[derive(serde::Serialize, Debug)]
pub struct GenericErrorResponse {
    pub message: String,
}

impl From<anyhow::Error> for GenericErrorResponse {
    fn from(err: anyhow::Error) -> Self {
        Self {
            message: err.to_string(),
        }
    }
}

impl From<anyhow::Error> for AuthServiceClientError {
    fn from(err: anyhow::Error) -> Self {
        AuthServiceClientError::Generic(GenericErrorResponse::from(err))
    }
}
