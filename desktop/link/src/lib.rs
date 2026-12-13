//! The desktop app's client for the core's socket (desktop/experience.md, section 12.1):
//! requests, answers and the live feed as `api` types, each request tagged with a generation
//! number. No GPUI. A stub for now.

pub use api::socket::{Hello, SocketMessage, SocketRequest};

#[cfg(test)]
mod tests {
    #[test]
    fn requests_use_the_api_paths() {
        let board = api::routes::route("board").expect("board route");
        let req = super::SocketRequest {
            id: 1,
            method: board.method,
            path: api::routes::fill(board.path, &[api::LOCAL_TEAM, "r1"]),
            body: None,
        };
        assert_eq!(req.path, "/v0/teams/local/repositories/r1/board");
    }
}
