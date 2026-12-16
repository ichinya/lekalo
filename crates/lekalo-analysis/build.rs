include!("../lekalo-core/build_minify.rs");

fn main() {
    emit_minified_contracts(&[
        "run-record.schema.v0.4.0.json",
        "run-assertions.schema.v0.4.0.json",
    ]);
}
