use crate::auth::header::AuthenticationError;
use crate::config::RegexType;
use crate::error::{ErrorKind, ErrorName};
use crate::model::enums::{MimeType, ResourceProperty, ResourceType};
use crate::string::SmallString;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use diesel::QueryResult;
use image::error::{ImageError, LimitError, LimitErrorKind};
use serde::Serialize;
use std::sync::Arc;
use thiserror::Error;
use utoipa::ToSchema;

pub type ApiResult<T> = Result<T, ApiError>;

#[derive(Debug)]
pub struct ByteSize(pub usize);

impl std::fmt::Display for ByteSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
        let mut value = self.0 as f64;
        let mut unit = 0;
        while value >= 1024.0 && unit < UNITS.len() - 1 {
            value /= 1024.0;
            unit += 1;
        }
        if unit == 0 {
            write!(f, "{} B", self.0)
        } else if value.fract() == 0.0 {
            write!(f, "{} {}", value as u64, UNITS[unit])
        } else {
            write!(f, "{value:.2} {}", UNITS[unit])
        }
    }
}

/// Giant error enum of doom
#[derive(Debug, Error)]
#[error(transparent)]
pub enum ApiError {
    #[error("{0} already exists")]
    AlreadyExists(ResourceProperty),
    #[error("URL targets a prohibited address")]
    BlockedUrl,
    #[error("File of type {0} did not match request with content-type '{1}'")]
    ContentTypeMismatch(MimeType, SmallString),
    #[error("Cyclic dependency detected in {0}s")]
    CyclicDependency(ResourceType),
    #[error("Cannot delete default {0}")]
    DeleteDefault(ResourceType),
    #[error("File exceeds maximum size of {0}")]
    FileTooLarge(ByteSize),
    #[error("Metadata exceeds maximum size of {0}")]
    MetadataTooLarge(ByteSize),
    #[error("Video file has no frames")]
    EmptyVideo,
    #[error("'{0}' does not match on {1} regex")]
    ExpressionFailsRegex(SmallString, RegexType),
    ExtensionRejection(#[from] axum::extract::rejection::ExtensionRejection),
    FailedAuthentication(#[from] AuthenticationError),
    FailedConnection(#[from] diesel::r2d2::PoolError),
    FailedEmailTransport(#[from] lettre::transport::smtp::Error),
    FailedQuery(#[from] diesel::result::Error),
    FfmpegError(Box<dyn std::error::Error + Send + Sync + 'static>),
    #[error("Image buffer of length {2} does not match dimensions {0}x{1}")]
    FrameBufferMismatch(u32, u32, usize),
    FromStr(#[from] Box<dyn std::error::Error + Send + Sync>),
    HeaderDeserialization(#[from] axum::http::header::ToStrError),
    #[error("{0} hidden")]
    Hidden(ResourceType),
    #[error("Insufficient privileges")]
    InsufficientPrivileges,
    #[error("Stated MIME type {0} does not match file magic bytes")]
    InvalidMagicBytes(MimeType),
    InvalidEmailAddress(#[from] lettre::address::AddressError),
    InvalidEmail(#[from] lettre::error::Error),
    InvalidHeader(#[from] reqwest::header::InvalidHeaderValue),
    #[error("Invalid sort token")]
    InvalidSort,
    #[error("Similarity threshold must be between 0.0 and 1.0")]
    InvalidSimilarityThreshold,
    InvalidTime(#[from] crate::search::TimeParsingError),
    #[error("Upload token is invalid")]
    InvalidUploadToken,
    #[error("Cannot create an anonymous user")]
    InvalidUserRank,
    Image(#[from] image::ImageError),
    JsonRejection(#[from] axum::extract::rejection::JsonRejection),
    JsonSerialization(#[from] serde_json::Error),
    #[error("Missing {0} content")]
    MissingContent(ResourceType),
    #[error("Form is missing content-type")]
    MissingContentType,
    #[error("Missing form data")]
    MissingFormData,
    #[error("Missing metadata form")]
    MissingMetadata,
    #[error("Missing smtp info")]
    MissingSmtpInfo,
    Multipart(#[from] axum::extract::multipart::MultipartError),
    MultipartRejection(#[from] axum::extract::multipart::MultipartRejection),
    #[error("Custom field '{0}' must be a non-negative integer")]
    NegativeCustomFieldValue(SmallString),
    #[error("{0} needs at least one name")]
    NoNamesGiven(ResourceType),
    NotAnInteger(#[from] std::num::ParseIntError),
    #[error("{0} not found")]
    NotFound(ResourceType),
    #[error("This action requires you to be logged in")]
    NotLoggedIn,
    Password(#[from] argon2::password_hash::Error),
    PathRejection(#[from] axum::extract::rejection::PathRejection),
    QueryRejection(#[from] axum::extract::rejection::QueryRejection),
    #[error("Search query exceeds maximum length of {0}")]
    QueryTooLong(ByteSize),
    Request(#[from] reqwest::Error),
    #[error("Someone else modified this in the meantime. Please try again.")]
    ResourceModified,
    #[error("Cannot merge {0} with itself")]
    SelfMerge(ResourceType),
    #[error("Detach or rehome this pool before this operation")]
    PoolHasRelationships,
    StdIo(#[from] std::io::Error),
    #[error("Tag suggestions are unavailable: {0}")]
    TagSuggestionUnavailable(String),
    #[error("You have used all {limit} of your tag suggestions for now. Try again in {wait}.")]
    TagSuggestionLimitReached {
        limit: usize,
        wait: String,
    },
    TaskJoin(#[from] tokio::task::JoinError),
    #[error("A password reset link is already active. Use the existing link or wait for it to expire.")]
    ResetAlreadyRequested,
    #[error("Password reset token is invalid")]
    UnauthorizedPasswordReset,
    UnsupportedExtension(#[from] crate::model::enums::ParseExtensionError),
}

impl ApiError {
    pub fn status_code(&self) -> StatusCode {
        use serde_json::error::Category;

        match self {
            Self::ExtensionRejection(err) => err.status(),
            Self::JsonRejection(err) => err.status(),
            Self::Multipart(err) => err.status(),
            Self::MultipartRejection(err) => err.status(),
            Self::PathRejection(err) => err.status(),
            Self::Request(err) => err.status().unwrap_or(StatusCode::BAD_REQUEST),
            Self::QueryRejection(err) => err.status(),
            Self::ContentTypeMismatch(..)
            | Self::HeaderDeserialization(_)
            | Self::InvalidMagicBytes(_)
            | Self::MissingContent(_)
            | Self::MissingContentType
            | Self::MissingFormData
            | Self::MissingMetadata
            | Self::QueryTooLong(_) => StatusCode::BAD_REQUEST,
            Self::NotLoggedIn | Self::Password(_) | Self::UnauthorizedPasswordReset => StatusCode::UNAUTHORIZED,
            Self::ResetAlreadyRequested => StatusCode::CONFLICT,
            Self::Hidden(_) | Self::InsufficientPrivileges => StatusCode::FORBIDDEN,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::AlreadyExists(_) | Self::ResourceModified => StatusCode::CONFLICT,
            Self::UnsupportedExtension(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::BlockedUrl
            | Self::CyclicDependency(_)
            | Self::DeleteDefault(_)
            | Self::FileTooLarge(_)
            | Self::MetadataTooLarge(_)
            | Self::EmptyVideo
            | Self::ExpressionFailsRegex(..)
            | Self::FfmpegError(_)
            | Self::FrameBufferMismatch(..)
            | Self::FromStr(_)
            | Self::Image(_)
            | Self::InvalidEmail(_)
            | Self::InvalidEmailAddress(_)
            | Self::InvalidSort
            | Self::InvalidSimilarityThreshold
            | Self::InvalidTime(_)
            | Self::InvalidUploadToken
            | Self::InvalidUserRank
            | Self::NegativeCustomFieldValue(_)
            | Self::NoNamesGiven(_)
            | Self::NotAnInteger(_)
            | Self::SelfMerge(_)
            | Self::PoolHasRelationships => StatusCode::UNPROCESSABLE_ENTITY,
            Self::FailedEmailTransport(_)
            | Self::FailedQuery(_)
            | Self::InvalidHeader(_)
            | Self::MissingSmtpInfo
            | Self::StdIo(_)
            | Self::TaskJoin(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::TagSuggestionLimitReached { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::FailedConnection(_) | Self::TagSuggestionUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::FailedAuthentication(err) => match err {
                AuthenticationError::FailedConnection(_) => StatusCode::SERVICE_UNAVAILABLE,
                AuthenticationError::FailedQuery(_) => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::UNAUTHORIZED,
            },
            Self::JsonSerialization(err) => match err.classify() {
                Category::Io | Category::Eof => StatusCode::INTERNAL_SERVER_ERROR,
                Category::Syntax | Category::Data => StatusCode::BAD_REQUEST,
            },
        }
    }

    fn category(&self) -> &'static str {
        match self {
            Self::AlreadyExists(_) => "Already Exists",
            Self::BlockedUrl => "Blocked URL",
            Self::ContentTypeMismatch(..) => "Content Type Mismatch",
            Self::CyclicDependency(_) => "Cyclic Dependency",
            Self::DeleteDefault(_) => "Delete Default",
            Self::FileTooLarge(_) => "File Too Large",
            Self::MetadataTooLarge(_) => "Metadata Too Large",
            Self::EmptyVideo => "Empty Video",
            Self::ExpressionFailsRegex(..) => "Expression Fails Regex",
            Self::ExtensionRejection(_) => "Extension Rejection",
            Self::FailedAuthentication(_) => "Failed Authentication",
            Self::FailedConnection(_) => "Failed Connection",
            Self::FailedEmailTransport(_) => "Failed Email Transport",
            Self::FailedQuery(_) => "Failed Query",
            Self::FfmpegError(_) => "FFmpeg Error",
            Self::FrameBufferMismatch(..) => "Frame Buffer Mismatch",
            Self::FromStr(_) => "FromStr Error",
            Self::HeaderDeserialization(_) => "Header Deserialization",
            Self::Hidden(_) => "Resource Hidden",
            Self::InsufficientPrivileges => "Insufficient Privileges",
            Self::InvalidEmailAddress(_) => "Invalid Email Address",
            Self::InvalidEmail(_) => "Invalid Email",
            Self::InvalidHeader(_) => "Invalid Header",
            Self::InvalidMagicBytes(_) => "Invalid Magic Bytes",
            Self::InvalidSort => "Invalid Sort",
            Self::InvalidSimilarityThreshold => "Invalid Similarity Threshold",
            Self::InvalidTime(_) => "Invalid Time",
            Self::InvalidUploadToken => "Invalid Upload Token",
            Self::InvalidUserRank => "Invalid User Rank",
            Self::Image(_) => "Image Error",
            Self::JsonRejection(_) => "JSON Rejection",
            Self::JsonSerialization(_) => "JSON Serialization Error",
            Self::MissingContent(_) => "Missing Content",
            Self::MissingContentType => "Missing Content Type",
            Self::MissingFormData => "Missing Form Data",
            Self::MissingMetadata => "Missing Metadata",
            Self::MissingSmtpInfo => "Missing SMTP Info",
            Self::TagSuggestionUnavailable(_) => "Tag Suggestions Unavailable",
            Self::TagSuggestionLimitReached { .. } => "Tag Suggestion Limit Reached",
            Self::Multipart(_) => "Multipart/Form-Data Error",
            Self::MultipartRejection(_) => "Multipart Rejection",
            Self::NegativeCustomFieldValue(_) => "Negative Custom Field Value",
            Self::NoNamesGiven(_) => "No Names Given",
            Self::NotAnInteger(_) => "Parse Int Error",
            Self::NotFound(_) => "Resource Not Found",
            Self::NotLoggedIn => "Not Logged In",
            Self::Password(_) => "Password Error",
            Self::PathRejection(_) => "Path Rejection",
            Self::QueryRejection(_) => "Query Rejection",
            Self::QueryTooLong(_) => "Query Too Long",
            Self::Request(_) => "Request Error",
            Self::ResourceModified => "Resource Modified",
            Self::SelfMerge(_) => "Self Merge",
            Self::PoolHasRelationships => "Pool Has Relationships",
            Self::StdIo(_) => "IO Error",
            Self::TaskJoin(_) => "Task Join Error",
            Self::ResetAlreadyRequested => "Reset Already Requested",
            Self::UnauthorizedPasswordReset => "Unauthorized Password Reset",
            Self::UnsupportedExtension(_) => "Unsupported extension",
        }
    }

    fn response(&self) -> ErrorResponse {
        ErrorResponse {
            name: self.kind(),
            title: self.category(),
            description: match self {
                Self::Multipart(err) => err.body_text(),
                _ if self.is_internal_error() => "An internal error occurred.".to_string(),
                _ => self.to_string(),
            },
        }
    }

    /// Returns true for unexpected server-side failures whose `Display` may embed
    /// raw internal detail (e.g. database or connection error text) that must not
    /// be sent to clients. The full detail is still logged server-side by the
    /// `log_error` middleware, which records `%err.to_string()` for every response.
    fn is_internal_error(&self) -> bool {
        matches!(
            self,
            Self::FailedConnection(_)
                | Self::FailedEmailTransport(_)
                | Self::FailedQuery(_)
                | Self::InvalidHeader(_)
                | Self::StdIo(_)
                | Self::TaskJoin(_)
                | Self::FailedAuthentication(
                    AuthenticationError::FailedConnection(_) | AuthenticationError::FailedQuery(_)
                )
        )
    }
}

impl From<LimitErrorKind> for ApiError {
    fn from(value: LimitErrorKind) -> Self {
        Self::Image(ImageError::Limits(LimitError::from(value)))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status_code(), Json(self.response())).into_response();
        response.extensions_mut().insert(Arc::new(self));
        response
    }
}

pub fn map_unique_violation<T>(result: QueryResult<T>, property: ResourceProperty) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::UniqueViolation, _)) => {
            Err(ApiError::AlreadyExists(property))
        }
        Err(err) => Err(err.into()),
    }
}

pub fn map_foreign_key_violation<T>(result: QueryResult<T>, resource: ResourceType) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _)) => Err(ApiError::NotFound(resource)),
        Err(err) => Err(err.into()),
    }
}

pub fn map_unique_or_foreign_key_violation<T>(
    result: QueryResult<T>,
    unique_property: ResourceProperty,
    foreign_resource: ResourceType,
) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::UniqueViolation, _)) => {
            Err(ApiError::AlreadyExists(unique_property))
        }
        Err(DeiselError::DatabaseError(DatabaseErrorKind::ForeignKeyViolation, _)) => {
            Err(ApiError::NotFound(foreign_resource))
        }
        Err(err) => Err(err.into()),
    }
}

/// Maps the pool-tree trigger constraint to a client-visible cycle error.
pub fn map_pool_tree_violation<T>(result: QueryResult<T>) -> ApiResult<T> {
    use diesel::result::DatabaseErrorKind;
    use diesel::result::Error as DeiselError;

    match result {
        Ok(value) => Ok(value),
        Err(DeiselError::DatabaseError(DatabaseErrorKind::CheckViolation, _)) => {
            Err(ApiError::CyclicDependency(ResourceType::Pool))
        }
        Err(err) => Err(err.into()),
    }
}

/// Response body for errors.
#[derive(Serialize, ToSchema)]
pub struct ErrorResponse {
    name: ErrorName,
    title: &'static str,
    description: String,
}
