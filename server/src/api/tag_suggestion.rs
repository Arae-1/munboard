use crate::api::doc::POST_TAG;
use crate::api::error::{ApiError, ApiResult};
use crate::app::AppState;
use crate::config::{Action, Config, TagSuggestionConfig};
use crate::content::decode;
use crate::content::upload::{self, PartName, UploadToken};
use crate::extract::{Ctx, Json, JsonOrMultipart, Path};
use crate::model::enums::ResourceType;
use axum::extract::DefaultBodyLimit;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use reqwest::{Client, Response, StatusCode, redirect};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

/// Longest edge, in pixels, of the copy sent to the tagging service.
const MAX_EDGE: u32 = 1568;
const JPEG_QUALITY: u8 = 85;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const LIMIT_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

type UsageMap = HashMap<Option<i64>, Vec<Instant>>;

/// When each user asked for suggestions within the last [`LIMIT_WINDOW`], keyed by user id.
/// Held in memory, so a server restart clears it.
static USAGE: LazyLock<Mutex<UsageMap>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn routes(config: &Config) -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(request))
        .route_layer(DefaultBodyLimit::max(config.max_multipart_body_size()))
        .routes(routes!(get))
}

/// Request body for asking for tag suggestions.
#[derive(Default, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TagSuggestionBody {
    /// Token referencing previously uploaded content.
    #[schema(value_type = Option<String>)]
    content_token: Option<UploadToken>,
    /// Where the content came from, if known. Helps the tagging service.
    source: Option<String>,
    /// Caption or description of the content, if known. Helps the tagging service.
    description: Option<String>,
}

/// Multipart form for asking for tag suggestions.
#[allow(dead_code)]
#[derive(ToSchema)]
struct MultipartTagSuggestion {
    /// JSON metadata (same structure as JSON request body).
    metadata: TagSuggestionBody,
    /// Content file (image, video, etc.).
    #[schema(format = Binary)]
    content: Option<String>,
}

/// Progress of a request for tag suggestions.
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
enum TagSuggestionState {
    Queued,
    Done,
    Failed,
}

/// A tag proposed by the tagging service.
#[derive(Deserialize, Serialize, ToSchema)]
struct SuggestedTag {
    /// Name of the tag. It may not exist on this site yet.
    name: String,
}

/// Tag suggestions for a piece of content, or the state of the request for them.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
struct TagSuggestion {
    /// Identifies this request when polling for its result.
    id: Uuid,
    state: TagSuggestionState,
    /// Number of requests ahead of this one while it is queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ahead: Option<u32>,
    /// Why the request failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// One sentence describing what the tagging service saw.
    #[serde(default)]
    scene: String,
    /// Tags the tagging service is confident about.
    #[serde(default)]
    tags: Vec<SuggestedTag>,
    /// Tags that may apply but could not be confirmed from the content.
    #[serde(default)]
    maybe: Vec<SuggestedTag>,
    /// Things in the content that the tagging service found no tag for.
    #[serde(default)]
    wanted: Vec<String>,
}

#[derive(Serialize)]
struct TaggerRequest<'a> {
    image: String,
    width: u32,
    height: u32,
    source: &'a str,
    description: &'a str,
}

#[derive(Deserialize)]
struct TaggerRefusal {
    error: String,
}

fn unavailable(reason: impl Into<String>) -> ApiError {
    ApiError::TagSuggestionUnavailable(reason.into())
}

fn settings(config: &Config) -> ApiResult<&TagSuggestionConfig> {
    config
        .tag_suggestions
        .as_ref()
        .ok_or_else(|| unavailable("this site has no tagging service"))
}

fn usage() -> MutexGuard<'static, UsageMap> {
    USAGE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Counts one request against `user`, or returns how long until they may ask again.
fn take(usage: &mut UsageMap, user: Option<i64>, limit: usize, now: Instant) -> Result<(), Duration> {
    if limit == 0 {
        return Ok(());
    }
    usage.retain(|_, times| {
        times.retain(|&time| now.saturating_duration_since(time) < LIMIT_WINDOW);
        !times.is_empty()
    });
    let times = usage.entry(user).or_default();
    if times.len() >= limit {
        // The request that has to expire before the user is back under the limit
        let blocking = times[times.len() - limit];
        return Err(LIMIT_WINDOW.saturating_sub(now.saturating_duration_since(blocking)));
    }
    times.push(now);
    Ok(())
}

/// Gives back a request that [`take`] counted at `taken`.
fn give_back(usage: &mut UsageMap, user: Option<i64>, taken: Instant) {
    if let Some(times) = usage.get_mut(&user)
        && let Some(index) = times.iter().position(|&time| time == taken)
    {
        times.remove(index);
    }
}

fn describe_wait(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    let (count, unit) = if minutes < 60 {
        (minutes, "minute")
    } else {
        (minutes.div_ceil(60), "hour")
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

fn client() -> ApiResult<Client> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|_| unavailable("the request could not be prepared"))
}

fn unreachable(err: reqwest::Error) -> ApiError {
    tracing::warn!("Tagging service request failed: {}", err.without_url());
    unavailable("the tagging service could not be reached")
}

/// Decodes the content behind `token` and returns a JPEG no larger than
/// [`MAX_EDGE`] on its longest edge, along with the original dimensions.
fn small_copy(config: &Config, token: &UploadToken) -> ApiResult<(Vec<u8>, u32, u32)> {
    let image = decode::representative_image(&token.path(config), token.mime_type())?;
    let (width, height) = (image.width(), image.height());
    let image = if width.max(height) > MAX_EDGE {
        image.resize(MAX_EDGE, MAX_EDGE, FilterType::Triangle)
    } else {
        image
    };

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY).encode_image(&image.to_rgb8())?;
    Ok((jpeg, width, height))
}

/// Turns the tagging service's answer into ours without passing on its
/// status code, which a browser would mistake for this site's own.
async fn relay(response: Response) -> ApiResult<Json<TagSuggestion>> {
    let status = response.status();
    if status.is_success() {
        return response
            .json()
            .await
            .map(Json)
            .map_err(|_| unavailable("the tagging service sent an answer that could not be read"));
    }

    tracing::warn!("Tagging service answered {status}");
    let reason = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => "the tagging service refused this site".into(),
        StatusCode::NOT_FOUND => "the tagging service no longer has that request".into(),
        StatusCode::PAYLOAD_TOO_LARGE | StatusCode::UNSUPPORTED_MEDIA_TYPE | StatusCode::TOO_MANY_REQUESTS => response
            .json::<TaggerRefusal>()
            .await
            .map_or_else(|_| format!("the tagging service answered {status}"), |refusal| refusal.error),
        _ => format!("the tagging service answered {status}"),
    };
    Err(unavailable(reason))
}

async fn request_impl(ctx: Ctx, body: TagSuggestionBody) -> ApiResult<Json<TagSuggestion>> {
    let settings = settings(&ctx.config)?;
    let token = body.content_token.ok_or(ApiError::MissingContent(ResourceType::Post))?;

    let limit = settings.user_daily_limit;
    let now = Instant::now();
    take(&mut usage(), ctx.client.id, limit, now).map_err(|wait| ApiError::TagSuggestionLimitReached {
        limit,
        wait: describe_wait(wait),
    })?;

    let result = send(&ctx.config, settings, &token, body.source.as_deref(), body.description.as_deref()).await;
    if result.is_err() {
        give_back(&mut usage(), ctx.client.id, now);
    }
    result
}

async fn send(
    config: &Config,
    settings: &TagSuggestionConfig,
    token: &UploadToken,
    source: Option<&str>,
    description: Option<&str>,
) -> ApiResult<Json<TagSuggestion>> {
    let (jpeg, width, height) = tokio::task::block_in_place(|| small_copy(config, token))?;

    let payload = TaggerRequest {
        image: BASE64_STANDARD.encode(jpeg),
        width,
        height,
        source: source.unwrap_or_default(),
        description: description.unwrap_or_default(),
    };
    let response = client()?
        .post(settings.url.clone())
        .bearer_auth(&*settings.token)
        .json(&payload)
        .send()
        .await
        .map_err(unreachable)?;
    relay(response).await
}

/// Asks the tagging service to suggest tags for some content.
///
/// The content is given the same way as for reverse search: a file, or the
/// token of a temporary upload. A reduced copy of it is sent to the tagging
/// service configured for this site. Suggestions take a while, so the answer
/// is usually `queued`; poll `GET /tag-suggestions/{id}` until the state
/// changes. Suggested tag names may not exist on this site. Each user may ask
/// a limited number of times within 24 hours; requests that fail to reach the
/// tagging service do not count.
#[utoipa::path(
    post,
    path = "/tag-suggestions",
    tag = POST_TAG,
    request_body(
        content(
            (TagSuggestionBody = "application/json"),
            (MultipartTagSuggestion = "multipart/form-data"),
        )
    ),
    responses(
        (status = 200, body = TagSuggestion),
        (status = 403, description = "Privileges are too low"),
        (status = 429, description = "The user has reached their daily limit"),
        (status = 503, description = "The tagging service is not configured or did not answer"),
    ),
)]
async fn request(ctx: Ctx, body: JsonOrMultipart<TagSuggestionBody>) -> ApiResult<Json<TagSuggestion>> {
    ctx.verify_privilege(Action::PostCreateIdentified)?;

    match body {
        JsonOrMultipart::Json(payload) => request_impl(ctx, payload).await,
        JsonOrMultipart::Multipart(payload) => {
            let decoded_body = upload::extract(&ctx.config, payload, [PartName::Content]).await?;
            let [content_token] = decoded_body.files;
            let mut suggestion_body = if let Some(metadata) = decoded_body.metadata {
                serde_json::from_slice(&metadata)?
            } else if content_token.is_some() {
                TagSuggestionBody::default()
            } else {
                return Err(ApiError::MissingFormData);
            };
            if let Some(content_token) = content_token {
                suggestion_body.content_token = Some(content_token);
            }
            request_impl(ctx, suggestion_body).await
        }
    }
}

/// Retrieves the state of a request for tag suggestions, with the suggestions once it is `done`.
#[utoipa::path(
    get,
    path = "/tag-suggestions/{id}",
    tag = POST_TAG,
    params(
        ("id" = Uuid, Path, description = "Identifier returned when the suggestions were requested"),
    ),
    responses(
        (status = 200, body = TagSuggestion),
        (status = 403, description = "Privileges are too low"),
        (status = 503, description = "The tagging service is not configured or did not answer"),
    ),
)]
async fn get(ctx: Ctx, Path(id): Path<Uuid>) -> ApiResult<Json<TagSuggestion>> {
    ctx.verify_privilege(Action::PostCreateIdentified)?;

    let settings = settings(&ctx.config)?;
    let url = format!("{}/{id}", settings.url.as_str().trim_end_matches('/'));
    let response = client()?
        .get(url)
        .bearer_auth(&*settings.token)
        .send()
        .await
        .map_err(unreachable)?;
    relay(response).await
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn each_user_has_their_own_limit() {
        let mut usage = UsageMap::new();
        let start = Instant::now();
        assert!(take(&mut usage, Some(1), 2, start).is_ok());
        assert!(take(&mut usage, Some(1), 2, start + Duration::from_secs(60)).is_ok());

        let later = start + Duration::from_secs(120);
        assert_eq!(take(&mut usage, Some(1), 2, later), Err(LIMIT_WINDOW - Duration::from_secs(120)));
        assert!(take(&mut usage, Some(2), 2, later).is_ok());
    }

    #[test]
    fn requests_stop_counting_after_the_window() {
        let mut usage = UsageMap::new();
        let start = Instant::now();
        assert!(take(&mut usage, Some(1), 1, start).is_ok());
        assert!(take(&mut usage, Some(1), 1, start + LIMIT_WINDOW - Duration::from_secs(1)).is_err());
        assert!(take(&mut usage, Some(1), 1, start + LIMIT_WINDOW).is_ok());
    }

    #[test]
    fn failed_requests_are_given_back() {
        let mut usage = UsageMap::new();
        let start = Instant::now();
        assert!(take(&mut usage, Some(1), 1, start).is_ok());
        give_back(&mut usage, Some(1), start);
        assert!(take(&mut usage, Some(1), 1, start).is_ok());
        assert!(take(&mut usage, Some(1), 1, start).is_err());
    }

    #[test]
    fn zero_means_no_limit() {
        let mut usage = UsageMap::new();
        let now = Instant::now();
        assert!((0..100).all(|_| take(&mut usage, Some(1), 0, now).is_ok()));
    }

    #[test]
    fn waits_are_readable() {
        assert_eq!(describe_wait(Duration::from_secs(5)), "1 minute");
        assert_eq!(describe_wait(Duration::from_secs(150)), "3 minutes");
        assert_eq!(describe_wait(Duration::from_secs(3600)), "1 hour");
        assert_eq!(describe_wait(LIMIT_WINDOW), "24 hours");
    }

    #[test]
    fn limit_defaults_to_fifty() {
        let settings = serde_json::json!({ "url": "https://tagger.example.com/api/suggest", "token": "t" });
        let settings: TagSuggestionConfig = serde_json::from_value(settings).unwrap();
        assert_eq!(settings.user_daily_limit, 50);
    }
}
