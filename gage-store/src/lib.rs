//! The Gage store and the service that receives sessions into it.
//!
//! [`service`] is an axum router, which is a tower service, that a server
//! mounts at the path it chooses.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, put};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tracing::{debug, error, info, warn};

use crate::encoding::Encoding;
use crate::sessions::{Attrs, ChangedSessions, Content, Error, Held, Sessions};
pub use crate::tokens::Origin;
use crate::tokens::Tokens;
pub use crate::user::{HUB_USER, User};

mod encoding;
pub mod id;
pub mod query;
pub mod sessions;
mod tokens;
mod user;

/// How much content a client aims to send in one request.
pub const MAX_CHUNK: usize = 4 * 1024 * 1024;

/// The most content one request may carry. What has a cursor is sent whole,
/// and one message can be long. It applies to the content both as it is sent
/// and once decoded.
pub const MAX_REQUEST: usize = 64 * 1024 * 1024;

/// The most that a request about a token may carry.
const MAX_AUTH: usize = 16 * 1024;

/// The most the attributes of a session may carry. Those of all sessions of a
/// user are in memory at once.
const MAX_ATTRS: usize = 64 * 1024;

/// The time of the user's last deletion of their data, in UNIX milliseconds,
/// or 0 when there was none. The list of sessions has it. A client sends the
/// one it knows of with what it writes, and is refused when there was a later
/// one, so that it does not send again what the user deleted.
pub const DELETION: &str = "gage-deletion";

/// The site that a computer names itself as in a request, so that the
/// server knows which it is before it sent a session and after it was
/// given another name. The value is a Display String of RFC 9651, which
/// [`sessions::named_site`] reads.
pub const SITE: &str = "gage-site";

/// What the site of a request is known by whatever it is called, when the
/// computer says. A site that comes with a name that its sessions do not
/// have was given another, and its sessions are then given it.
pub const SITE_ID: &str = "gage-site-id";

/// The longest id of a site.
const MAX_SITE_ID: usize = 64;

/// How many requests with content are received at once. Each is in memory as
/// a whole, and twice while it is decoded. Others wait, and their content is
/// not read until then.
const MAX_UPLOADS: usize = 16;

/// How long the content of one request may take to arrive.
const UPLOAD_TIME: Duration = Duration::from_secs(120);

/// What the user of a hub is called where a name is shown.
pub const USER_NAME: &str = "local";

/// The one user that a hub is for.
pub fn hub_user() -> User {
    User {
        id: HUB_USER,
        login: USER_NAME.to_string(),
    }
}

/// What the service needs to answer a request.
#[derive(Debug)]
pub struct Store {
    tokens: Tokens,
    sessions: Sessions,
    cache: PathBuf,
    uploads: Arc<Semaphore>,
    /// How many requests with content were stored since the start.
    uploaded: AtomicU64,
    /// What each site was last known to be called, by its user and its
    /// id, so that the sessions are only looked through when a site comes
    /// with another name.
    site_names: Mutex<HashMap<(u64, String), String>>,
}

/// Where the hub whose files are under `root` keeps the tokens that it
/// issued.
fn issued(root: &Path) -> PathBuf {
    root.join("secrets").join("issued")
}

/// What names `token` where a hub keeps it, which does not give the token.
pub fn token_id(token: &str) -> String {
    tokens::id_of(token)
}

/// Make the token that `id` names prove nothing from here on to the hub
/// whose files are under `root`. A hub that runs takes it no longer.
pub fn revoke_token(root: &Path, id: &str) -> io::Result<()> {
    tokens::revoke_id(&issued(root), id)
}

impl Store {
    /// The store of the hub whose files are under `root`, which is created
    /// when missing. The sessions are under `data`, what is made from them
    /// is under `cache`, and the tokens that the hub issued are under
    /// `secrets`.
    pub fn open(root: &Path) -> io::Result<Self> {
        Ok(Self {
            tokens: Tokens::open(issued(root))?,
            sessions: Sessions::new(&root.join("data"))?,
            cache: root.join("cache"),
            uploads: Arc::new(Semaphore::new(MAX_UPLOADS)),
            uploaded: AtomicU64::new(0),
            site_names: Mutex::default(),
        })
    }

    /// Keep a session whole, in place of what there was of it.
    pub fn keep(&self, user: &User, id: &str, attrs: &Attrs, content: &[u8]) -> Result<(), Error> {
        self.sessions.put(user, id, attrs, true, None)?;
        let name = (attrs.session_type.as_str(), id);
        self.sessions.append(user, name, 0, None, content, None)?;
        Ok(())
    }

    /// Where the sessions are kept.
    pub fn root(&self) -> &Path {
        self.sessions.root()
    }

    /// Where the sessions of a user are kept. A hub is for one, so that is
    /// where all of them are.
    pub fn user_dir(&self, user_id: u64) -> PathBuf {
        self.sessions.user_dir(user_id)
    }

    /// Where what is made from the sessions is kept, such as the index. It
    /// can be deleted, and is then made again.
    pub fn cache_dir(&self) -> &Path {
        &self.cache
    }

    /// Where query results are kept for reading page by page. They hold
    /// what the sessions say, and can be deleted.
    pub fn results_dir(&self) -> PathBuf {
        self.cache.join("results")
    }

    /// The sessions held for the user with this id, from every site.
    pub fn sessions_of(&self, user_id: u64) -> Result<Vec<Held>, Error> {
        self.sessions.list(user_id)
    }

    /// What tells whether a page that shows the sessions of a user is as
    /// they are now. It is another after each change of them, and after a
    /// restart. Read it before the sessions that the page is made from.
    pub fn sessions_stamp(&self, user_id: u64) -> String {
        self.sessions.stamp(user_id)
    }

    /// Give this user another [`sessions_stamp`](Self::sessions_stamp), as
    /// when something that a page shows with their sessions changed.
    pub fn touch_sessions(&self, user_id: u64) {
        self.sessions.touch(user_id);
    }

    /// How many requests with content are being received or stored.
    pub fn uploads(&self) -> usize {
        MAX_UPLOADS.saturating_sub(self.uploads.available_permits())
    }

    /// How many requests with content were stored since the server started.
    pub fn uploaded(&self) -> u64 {
        self.uploaded.load(Ordering::Relaxed)
    }

    /// The sessions held for `user`, from every site.
    pub fn sessions(&self, user: &User) -> Result<Vec<Held>, Error> {
        self.sessions.list(user.id)
    }

    /// The session of a user with this type and id, when there is one.
    pub fn session_of(
        &self,
        user_id: u64,
        session_type: &str,
        id: &str,
    ) -> Result<Option<Held>, Error> {
        self.sessions.get(user_id, session_type, id)
    }

    /// A session's content as the client sent it.
    pub fn content(&self, user_id: u64, session: &Held) -> Result<Content, Error> {
        self.sessions.content(user_id, session)
    }

    /// A session's content from its byte `start` on.
    pub fn content_from(&self, user_id: u64, session: &Held, start: u64) -> Result<Content, Error> {
        self.sessions.content_from(user_id, session, start)
    }

    /// The ids of the users whose sessions changed since the last call,
    /// with which of them did, and on the first call those of all users.
    pub fn take_changed(&self) -> BTreeMap<u64, ChangedSessions> {
        self.sessions.take_changed()
    }

    /// Have [`take_changed`](Self::take_changed) give this user again, with
    /// `change`. This does not end a [`wait_for_push`](Self::wait_for_push).
    pub fn mark_changed(&self, user_id: u64, change: ChangedSessions) {
        self.sessions.mark_changed(user_id, change);
    }

    /// Wait until a client has sent something since the last
    /// [`take_changed`](Self::take_changed), but no longer than `limit`.
    /// Returns whether one has.
    pub fn wait_for_push(&self, limit: Duration) -> bool {
        self.sessions.wait_for_push(limit)
    }

    /// Join the pieces of a session's content when there are many.
    pub fn merge(&self, user_id: u64, session: &Held) -> Result<(), Error> {
        self.sessions.merge(user_id, session)
    }

    /// The user that a request's `Authorization: Bearer <token>` header
    /// proves, with the token, or 401 when the header is absent or the token
    /// is not one that the hub issued.
    pub fn authenticate<'a>(&self, headers: &'a HeaderMap) -> Result<(User, &'a str), StatusCode> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or_else(|| refused("no token was sent"))?;
        let user = self
            .tokens
            .user(token)
            .map_err(|e| failed(StatusCode::INTERNAL_SERVER_ERROR, "reading a token", e))?;
        let Some(user) = user else {
            return Err(refused("the token is not an issued one"));
        };
        debug!(user = user.login, id = user.id, "authenticated");
        Ok((user, token))
    }

    /// Issue a token to `user`, whom the caller knows to be who asks for
    /// it. `origin` is what is known of the computer that it is for.
    pub fn issue_token(&self, user: &User, origin: Origin) -> io::Result<String> {
        let token = self.tokens.issue(user, origin)?;
        info!(user = user.login, id = user.id, "issued a token");
        Ok(token)
    }

    /// The user that `token` proves, or `None` when it is not an issued one.
    pub fn user(&self, token: &str) -> io::Result<Option<User>> {
        self.tokens.user(token)
    }

    /// Make `token` prove nothing from here on, as its holder asks.
    pub fn revoke(&self, token: &str) -> io::Result<()> {
        self.tokens.revoke(token)
    }

    /// Have the sessions of the site with the id `site_id` say that it is
    /// called `name`, when the site comes with another name than it was
    /// last known by. A request is served whether or not this is done.
    fn name_site(&self, user: &User, site_id: &str, name: &str) {
        let key = (user.id, site_id.to_string());
        {
            let names = self.site_names.lock();
            let names = names.unwrap_or_else(PoisonError::into_inner);
            if names.get(&key).map(String::as_str) == Some(name) {
                return;
            }
        }
        match self.sessions.name_site(user.id, site_id, name) {
            Ok(renamed) => {
                if renamed > 0 {
                    info!(
                        user = user.login,
                        site = name,
                        renamed,
                        "a site has another name"
                    );
                }
                let names = self.site_names.lock();
                let mut names = names.unwrap_or_else(PoisonError::into_inner);
                names.insert(key, name.to_string());
            }
            Err(e) => warn!(
                user = user.login,
                "the sessions of a site were not renamed: {e:?}"
            ),
        }
    }
}

/// The service that receives requests from a client.
pub fn service(store: Arc<Store>) -> Router {
    let of_user = Router::new()
        .route("/sessions", get(list_sessions))
        .route(
            "/sessions/{session_type}/{id}",
            put(put_session).layer(DefaultBodyLimit::max(MAX_ATTRS)),
        )
        .route(
            "/sessions/{session_type}/{id}/content",
            patch(append_content).layer(DefaultBodyLimit::max(MAX_REQUEST)),
        )
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&store),
            require_user,
        ));
    let auth = get(status)
        .delete(revoke)
        .layer(DefaultBodyLimit::max(MAX_AUTH));
    Router::new()
        .route("/auth", auth)
        .merge(of_user)
        .with_state(store)
}

/// Refuse a request that does not prove a user, and leave the user of one
/// that does in the request's extensions.
///
/// This comes before a handler takes the body, which is then in memory, so
/// that only a user can have the server hold one.
pub async fn require_user(
    State(store): State<Arc<Store>>,
    mut request: Request,
    next: Next,
) -> Result<Response, Response> {
    let (user, _) = store
        .authenticate(request.headers())
        .map_err(IntoResponse::into_response)?;
    let headers = request.headers();
    let told = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let site = told(SITE).and_then(sessions::named_site);
    let site_id = told(SITE_ID).filter(|id| !id.is_empty() && id.len() <= MAX_SITE_ID);
    if let (Some(id), Some(name)) = (site_id, &site) {
        store.name_site(&user, id, name);
    }
    request.extensions_mut().insert(user);
    Ok(next.run(request).await)
}

/// Who a token proves the sender to be.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// What the user is called.
    pub login: String,
}

async fn revoke(
    State(store): State<Arc<Store>>,
    headers: HeaderMap,
) -> Result<StatusCode, Response> {
    let (user, token) = store
        .authenticate(&headers)
        .map_err(IntoResponse::into_response)?;
    store.revoke(token).map_err(|e| {
        failed(StatusCode::INTERNAL_SERVER_ERROR, "revoking a token", e).into_response()
    })?;
    info!(user = user.login, id = user.id, "revoked a token");
    Ok(StatusCode::NO_CONTENT)
}

async fn status(
    State(store): State<Arc<Store>>,
    headers: HeaderMap,
) -> Result<Json<Status>, Response> {
    let (user, _) = store
        .authenticate(&headers)
        .map_err(IntoResponse::into_response)?;
    Ok(Json(Status { login: user.login }))
}

/// How a session's attributes are to be taken.
#[derive(Serialize, Deserialize)]
pub struct PutSession {
    /// Drop the content held before, for a session that was rewritten.
    #[serde(default)]
    pub restart: bool,
}

/// Where in a session's content a request's body goes.
#[derive(Serialize, Deserialize)]
pub struct AppendContent {
    pub offset: u64,
    /// What the session's cursor is once the server has this content.
    pub cursor: Option<String>,
}

/// How much of a session's content the server has.
#[derive(Serialize, Deserialize)]
pub struct Size {
    pub size: u64,
}

async fn list_sessions(
    State(store): State<Arc<Store>>,
    Extension(user): Extension<User>,
) -> Result<impl IntoResponse, Response> {
    let (deletion, held) = blocking(move || {
        // Read first. A deletion that comes in between is then one that the
        // client does not know of.
        let deletion = store.sessions.last_deletion(user.id)?;
        Ok((deletion, store.sessions(&user)?))
    })
    .await?;
    let deletion = [(DELETION, deletion.to_string())];
    Ok((encoding::ACCEPTED, deletion, Json(held)))
}

/// The last deletion that the client says it knows of.
fn known_deletion(headers: &HeaderMap) -> Result<Option<u64>, Response> {
    let Some(value) = headers.get(DELETION) else {
        return Ok(None);
    };
    let time = value.to_str().ok().and_then(|text| text.parse().ok());
    time.map(Some).ok_or_else(|| {
        let reason = "the time of the last deletion is not a number";
        warn!(reason, "invalid request");
        (StatusCode::BAD_REQUEST, reason).into_response()
    })
}

async fn put_session(
    State(store): State<Arc<Store>>,
    UrlPath((session_type, id)): UrlPath<(String, String)>,
    Query(query): Query<PutSession>,
    Extension(user): Extension<User>,
    headers: HeaderMap,
    Json(attrs): Json<Attrs>,
) -> Result<StatusCode, Response> {
    let deletion = known_deletion(&headers)?;
    if session_type != attrs.session_type {
        let reason = "the address and the attributes name different session types";
        return Err((StatusCode::BAD_REQUEST, reason).into_response());
    }
    blocking(move || {
        store
            .sessions
            .put(&user, &id, &attrs, query.restart, deletion)?;
        info!(
            site = attrs.site,
            id,
            size = attrs.native_size,
            restart = query.restart,
            "receiving session"
        );
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn append_content(
    State(store): State<Arc<Store>>,
    UrlPath((session_type, id)): UrlPath<(String, String)>,
    Query(query): Query<AppendContent>,
    Extension(user): Extension<User>,
    request: Request,
) -> Result<Json<Size>, Response> {
    let Some(encoding) = Encoding::of(request.headers()) else {
        warn!(id, "content has an unknown encoding");
        return Err((StatusCode::UNSUPPORTED_MEDIA_TYPE, encoding::ACCEPTED).into_response());
    };
    let deletion = known_deletion(request.headers())?;
    let upload = Arc::clone(&store.uploads)
        .acquire_owned()
        .await
        .map_err(|e| {
            failed(StatusCode::INTERNAL_SERVER_ERROR, "receiving content", e).into_response()
        })?;
    let body = timeout(UPLOAD_TIME, Bytes::from_request(request, &()))
        .await
        .map_err(|_elapsed| {
            warn!(id, "content took too long to arrive");
            StatusCode::REQUEST_TIMEOUT.into_response()
        })?
        .map_err(IntoResponse::into_response)?;
    blocking(move || {
        // Held until the content is stored, even when the client goes away.
        let _upload = upload;
        let bytes = encoding.decode(&body, MAX_REQUEST)?;
        let size = store.sessions.append(
            &user,
            (&session_type, &id),
            query.offset,
            query.cursor,
            &bytes,
            deletion,
        )?;
        store.uploaded.fetch_add(1, Ordering::Relaxed);
        debug!(
            id,
            bytes = bytes.len(),
            received = body.len(),
            size,
            "received content"
        );
        Ok(Json(Size { size }))
    })
    .await
}

/// Run work on files off the threads that serve requests, and give its
/// failure as a response.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Response> {
    let result = tokio::task::spawn_blocking(work).await.map_err(|e| {
        failed(StatusCode::INTERNAL_SERVER_ERROR, "storing a session", e).into_response()
    })?;
    result.map_err(|e| match e {
        Error::Invalid(reason) => {
            warn!(reason, "invalid request");
            (StatusCode::BAD_REQUEST, reason).into_response()
        }
        Error::NotFound => StatusCode::NOT_FOUND.into_response(),
        Error::Deleted => {
            info!("refused: the client does not know that the user deleted their data");
            StatusCode::PRECONDITION_FAILED.into_response()
        }
        Error::TooLarge => {
            warn!("content is too large once decoded");
            StatusCode::PAYLOAD_TOO_LARGE.into_response()
        }
        Error::Offset(size) => (StatusCode::CONFLICT, Json(Size { size })).into_response(),
        Error::Io(e) => {
            failed(StatusCode::INTERNAL_SERVER_ERROR, "storing a session", e).into_response()
        }
    })
}

/// Log why a request was refused. The token itself is never logged.
fn refused(reason: &str) -> StatusCode {
    warn!(reason, "refused");
    StatusCode::UNAUTHORIZED
}

/// Log a failure, which the client sees only as `status`.
fn failed(status: StatusCode, action: &str, error: impl Display) -> StatusCode {
    error!(%error, "{action} failed");
    status
}
