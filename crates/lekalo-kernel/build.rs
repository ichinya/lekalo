include!("../lekalo-core/build_minify.rs");

fn main() {
    emit_minified_contracts(&[
        "target-protocol.schema.v0.9.1.json",
        "target-protocol.schema.v1.1.0.json",
        "target-protocol.schema.v1.2.0.json",
        "target-protocol.schema.v1.3.1.json",
        "target-protocol.schema.v1.4.0.json",
        "native-gate-run.schema.v1.0.0.json",
        "native-execution-plan.schema.v1.0.0.json",
        "native-tool-catalog.schema.v1.0.0.json",
        "native-execution-report.schema.v1.0.0.json",
        "native-execution-plan.schema.v0.9.1.json",
        "native-execution-policy.schema.v0.9.1.json",
        "native-tool-catalog.schema.v0.9.1.json",
    ]);
}
