include!("../lekalo-core/build_minify.rs");

fn main() {
    emit_minified_contracts(&[
        "watch-event.schema.v0.8.14.json",
        "watch-event.schema.v1.3.0.json",
    ]);
}
