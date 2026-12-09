//! Loopback bind validation and HTTP request security guards for the Control Room API.

use crate::error::ApiError;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Default port for the local Control Room server.
pub const DEFAULT_CONTROL_ROOM_PORT: u16 = 8484;

/// Default maximum request body size in bytes (1 MiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;

/// Minimum required length for unguessable session and CSRF tokens.
pub const MIN_SECURITY_TOKEN_LEN: usize = 16;

/// Validated loopback-only socket bind configuration (`127.0.0.1` or `::1`).
///
/// Enforces ADR-0005 and `THREAT_MODEL.md`: `0.0.0.0`, `::`, LAN, and public IP
/// bindings are unconditionally rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackBindConfig {
    addr: SocketAddr,
}

impl LoopbackBindConfig {
    /// Creates a [`LoopbackBindConfig`] from a [`SocketAddr`], rejecting any non-loopback IP.
    pub fn new(addr: SocketAddr) -> Result<Self, ApiError> {
        let ip = addr.ip();
        let is_exact_loopback =
            ip == IpAddr::V4(Ipv4Addr::LOCALHOST) || ip == IpAddr::V6(Ipv6Addr::LOCALHOST);
        if !is_exact_loopback {
            return Err(ApiError::InvalidBindAddress {
                reason: format!("control room must bind to 127.0.0.1 or ::1 only; rejected '{ip}'"),
            });
        }
        Ok(Self { addr })
    }

    /// Parses and validates a `host:port` bind string (for example `127.0.0.1:8484` or `[::1]:8484`).
    pub fn parse(raw: &str) -> Result<Self, ApiError> {
        let trimmed = raw.trim();
        let addr: SocketAddr = trimmed.parse().map_err(|_| ApiError::InvalidBindAddress {
            reason: "invalid socket address syntax".to_string(),
        })?;
        Self::new(addr)
    }

    /// Returns the default `127.0.0.1:8484` loopback configuration.
    #[must_use]
    pub const fn default_local() -> Self {
        Self {
            addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_CONTROL_ROOM_PORT),
        }
    }

    /// Returns the validated [`SocketAddr`].
    #[must_use]
    pub const fn socket_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the bound port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Returns the exact `Host` header values permitted for this loopback bind.
    #[must_use]
    pub fn allowed_hosts(&self) -> Vec<String> {
        let port = self.addr.port();
        match self.addr.ip() {
            IpAddr::V4(_) => vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")],
            IpAddr::V6(_) => vec![format!("[::1]:{port}"), format!("localhost:{port}")],
        }
    }

    /// Returns the exact `Origin` header values permitted for this loopback bind.
    #[must_use]
    pub fn allowed_origins(&self) -> Vec<String> {
        self.allowed_hosts()
            .into_iter()
            .map(|host| format!("http://{host}"))
            .collect()
    }
}

impl Default for LoopbackBindConfig {
    fn default() -> Self {
        Self::default_local()
    }
}

/// Unguessable per-session bearer token with redacted [`fmt::Debug`] formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken(String);

impl SessionToken {
    /// Validates and constructs a [`SessionToken`].
    pub fn new(raw: impl Into<String>) -> Result<Self, ApiError> {
        validate_secret_token(raw.into(), "session_token").map(Self)
    }

    /// Returns the token bytes for constant-time comparison.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

/// Unguessable per-session CSRF token with redacted [`fmt::Debug`] formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct CsrfToken(String);

impl CsrfToken {
    /// Validates and constructs a [`CsrfToken`].
    pub fn new(raw: impl Into<String>) -> Result<Self, ApiError> {
        validate_secret_token(raw.into(), "csrf_token").map(Self)
    }

    /// Returns the token bytes for constant-time comparison.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl fmt::Debug for CsrfToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CsrfToken(<redacted>)")
    }
}

/// Framework-agnostic HTTP method for Control Room routing and security checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HttpMethod {
    /// HTTP `GET`.
    Get,
    /// HTTP `POST`.
    Post,
    /// HTTP `PUT`.
    Put,
    /// HTTP `PATCH`.
    Patch,
    /// HTTP `DELETE`.
    Delete,
    /// HTTP `HEAD`.
    Head,
    /// HTTP `OPTIONS`.
    Options,
}

impl HttpMethod {
    /// Returns `true` if this HTTP method can mutate state and requires CSRF + Origin protection.
    #[must_use]
    pub const fn is_state_changing(self) -> bool {
        matches!(self, Self::Post | Self::Put | Self::Patch | Self::Delete)
    }
}

/// Framework-agnostic HTTP request passed into [`ApiSecurityGuard`] and [`crate::ControlRoomApiHandler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiRequest {
    /// HTTP request method.
    pub method: HttpMethod,
    /// Request path without query string or with optional query string (e.g. `/api/v1/tasks`).
    pub path: String,
    /// `Host` header value.
    pub host: Option<String>,
    /// `Origin` header value.
    pub origin: Option<String>,
    /// `X-CSRF-Token` header value.
    pub csrf_token: Option<String>,
    /// `Authorization` header value (expected `Bearer <token>`).
    pub authorization: Option<String>,
    /// Raw request body bytes.
    pub body: Vec<u8>,
}

/// Security guard enforcing Host, Origin, CSRF, bearer token, and body-size invariants.
#[derive(Debug, Clone)]
pub struct ApiSecurityGuard {
    allowed_hosts: Vec<String>,
    allowed_origins: Vec<String>,
    session_token: SessionToken,
    csrf_token: CsrfToken,
    max_body_bytes: usize,
}

impl ApiSecurityGuard {
    /// Constructs a new [`ApiSecurityGuard`] bound to `bind_config`.
    pub fn new(
        bind_config: &LoopbackBindConfig,
        session_token: SessionToken,
        csrf_token: CsrfToken,
        max_body_bytes: usize,
    ) -> Result<Self, ApiError> {
        if max_body_bytes == 0 {
            return Err(ApiError::InvalidRequest {
                message: "max_body_bytes must be greater than zero".to_string(),
            });
        }
        Ok(Self {
            allowed_hosts: bind_config.allowed_hosts(),
            allowed_origins: bind_config.allowed_origins(),
            session_token,
            csrf_token,
            max_body_bytes,
        })
    }

    /// Returns the configured maximum request body size in bytes.
    #[must_use]
    pub const fn max_body_bytes(&self) -> usize {
        self.max_body_bytes
    }

    /// Validates all security invariants for an incoming [`ApiRequest`].
    pub fn validate_request(&self, req: &ApiRequest) -> Result<(), ApiError> {
        self.validate_body_size(&req.body)?;
        self.validate_host(req.host.as_deref())?;
        self.validate_origin(req.method, req.origin.as_deref())?;
        self.validate_bearer_token(req.authorization.as_deref())?;
        if req.method.is_state_changing() {
            self.validate_csrf(req.csrf_token.as_deref())?;
        }
        Ok(())
    }

    /// Validates that the request body does not exceed `max_body_bytes`.
    pub fn validate_body_size(&self, body: &[u8]) -> Result<(), ApiError> {
        if body.len() > self.max_body_bytes {
            return Err(ApiError::PayloadTooLarge {
                max_bytes: self.max_body_bytes,
                actual_bytes: body.len(),
            });
        }
        Ok(())
    }

    /// Validates the `Host` header against the configured loopback allowlist.
    pub fn validate_host(&self, host: Option<&str>) -> Result<(), ApiError> {
        let Some(raw_host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
            return Err(ApiError::Forbidden {
                reason: "missing Host header",
            });
        };
        if raw_host.contains('@')
            || raw_host.contains('/')
            || raw_host.chars().any(char::is_whitespace)
        {
            return Err(ApiError::Forbidden {
                reason: "malformed Host header",
            });
        }
        let normalized = raw_host.to_ascii_lowercase();
        if self
            .allowed_hosts
            .iter()
            .any(|allowed| allowed == &normalized)
        {
            Ok(())
        } else {
            Err(ApiError::Forbidden {
                reason: "untrusted Host header",
            })
        }
    }

    /// Validates the `Origin` header (no wildcard `*`, no `null`, exact loopback origin match).
    pub fn validate_origin(
        &self,
        method: HttpMethod,
        origin: Option<&str>,
    ) -> Result<(), ApiError> {
        match origin.map(str::trim) {
            None | Some("") => {
                if method.is_state_changing() {
                    Err(ApiError::Forbidden {
                        reason: "missing Origin header on state-changing request",
                    })
                } else {
                    Ok(())
                }
            }
            Some("*") => Err(ApiError::Forbidden {
                reason: "wildcard Origin is forbidden",
            }),
            Some(raw_origin) => {
                let normalized = raw_origin.to_ascii_lowercase();
                if self
                    .allowed_origins
                    .iter()
                    .any(|allowed| allowed == &normalized)
                {
                    Ok(())
                } else {
                    Err(ApiError::Forbidden {
                        reason: "untrusted Origin header",
                    })
                }
            }
        }
    }

    /// Validates the `Authorization: Bearer <token>` header using constant-time comparison.
    pub fn validate_bearer_token(&self, authorization: Option<&str>) -> Result<(), ApiError> {
        let Some(header) = authorization.map(str::trim) else {
            return Err(ApiError::Unauthorized {
                reason: "missing Authorization header",
            });
        };
        let Some(token) = header.strip_prefix("Bearer ") else {
            return Err(ApiError::Unauthorized {
                reason: "Authorization header must use Bearer scheme",
            });
        };
        let token = token.trim();
        if token.is_empty() || !constant_time_eq(token.as_bytes(), self.session_token.as_bytes()) {
            return Err(ApiError::Unauthorized {
                reason: "invalid session bearer token",
            });
        }
        Ok(())
    }

    /// Validates the `X-CSRF-Token` header using constant-time comparison.
    pub fn validate_csrf(&self, csrf_token: Option<&str>) -> Result<(), ApiError> {
        let Some(token) = csrf_token.map(str::trim).filter(|t| !t.is_empty()) else {
            return Err(ApiError::Forbidden {
                reason: "missing X-CSRF-Token header",
            });
        };
        if !constant_time_eq(token.as_bytes(), self.csrf_token.as_bytes()) {
            return Err(ApiError::Forbidden {
                reason: "invalid X-CSRF-Token header",
            });
        }
        Ok(())
    }
}

fn validate_secret_token(raw: String, field: &str) -> Result<String, ApiError> {
    if raw.len() < MIN_SECURITY_TOKEN_LEN {
        return Err(ApiError::InvalidRequest {
            message: format!("{field} must be at least {MIN_SECURITY_TOKEN_LEN} characters"),
        });
    }
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ApiError::InvalidRequest {
            message: format!("{field} must not contain whitespace or control characters"),
        });
    }
    Ok(raw)
}

/// Constant-time equality check for equal-length secret byte slices.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&lhs, &rhs) in a.iter().zip(b.iter()) {
        diff |= lhs ^ rhs;
    }
    diff == 0
}
