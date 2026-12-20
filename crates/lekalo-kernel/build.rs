include!("../lekalo-core/build_minify.rs");

fn main() {
    emit_minified_contracts(&[
        "native-gate-run.schema.v1.0.0.json",
        "native-execution-plan.schema.v1.0.0.json",
        "native-tool-catalog.schema.v1.0.0.json",
        "native-execution-report.schema.v1.0.0.json",
        "native-execution-plan.schema.v0.9.1.json",
        "native-execution-policy.schema.v0.9.1.json",
        "native-tool-catalog.schema.v0.9.1.json",
        "change-history.schema.v0.8.0.json",
        "ownership-status.schema.v1.0.0.json",
        "ownership-trace.schema.v1.0.0.json",
        "ownership-transition-request.schema.v1.0.0.json",
        "ownership-transition-plan.schema.v1.0.0.json",
        "ownership-verification.schema.v1.0.0.json",
        "ownership-transition-receipt.schema.v1.0.0.json",
        "ownership-state.schema.v1.0.0.json",
        "ownership-journal.schema.v1.0.0.json",
        "ownership-rollback-plan.schema.v1.0.0.json",
    ]);
}
