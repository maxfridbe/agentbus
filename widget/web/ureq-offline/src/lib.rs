//! The part of ureq the panel uses, for a page: every request fails at once, as with no network.
use std::time::Duration;

#[derive(Debug)]
pub struct Error;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no network in the page")
    }
}

impl std::error::Error for Error {}

pub struct Agent;
pub struct Config;
pub struct ConfigBuilder;

impl Agent {
    pub fn config_builder() -> ConfigBuilder {
        ConfigBuilder
    }
    pub fn get(&self, _: &str) -> Request {
        Request
    }
    pub fn post(&self, _: &str) -> Request {
        Request
    }
    pub fn put(&self, _: &str) -> Request {
        Request
    }
    pub fn delete(&self, _: &str) -> Request {
        Request
    }
}

impl ConfigBuilder {
    pub fn timeout_global(self, _: Option<Duration>) -> Self {
        self
    }
    pub fn timeout_connect(self, _: Option<Duration>) -> Self {
        self
    }
    pub fn http_status_as_error(self, _: bool) -> Self {
        self
    }
    pub fn build(self) -> Config {
        Config
    }
}

impl From<Config> for Agent {
    fn from(_: Config) -> Agent {
        Agent
    }
}

pub struct Request;

impl Request {
    pub fn header(self, _: &str, _: &str) -> Self {
        self
    }
    pub fn call(self) -> Result<Response, Error> {
        Err(Error)
    }
    pub fn send<B: AsRef<[u8]>>(self, _: B) -> Result<Response, Error> {
        Err(Error)
    }
}

pub struct Response(Body);
pub struct Body;
pub struct BodyWithConfig;

impl Response {
    pub fn body_mut(&mut self) -> &mut Body {
        &mut self.0
    }
}

impl Body {
    pub fn read_to_string(&mut self) -> Result<String, Error> {
        Err(Error)
    }
    pub fn with_config(&mut self) -> BodyWithConfig {
        BodyWithConfig
    }
}

impl BodyWithConfig {
    pub fn limit(self, _: u64) -> Self {
        self
    }
    pub fn read_to_string(self) -> Result<String, Error> {
        Err(Error)
    }
}
