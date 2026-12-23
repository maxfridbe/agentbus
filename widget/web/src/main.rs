//! The panel, compiled for a browser (Emscripten): the same sources (../../src/main.rs); its platform side is
//! ../../src/web.rs, the page web/index.html
#![allow(dead_code)]

#[path = "../../src/main.rs"]
mod panel;

fn main() {
    panel::web::start();
}
