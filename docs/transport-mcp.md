# Lekalo MCP tool transport attachment

Status: **Implemented** (issue #187, [ADR-0051](adr/0051-mcp-transport.md)).

The closed, versioned attachment
[`contracts/transport-mcp.schema.v1.3.7.json`](../contracts/transport-mcp.schema.v1.3.7.json)
(`lekalo/transport-mcp/v1.3.7`, identity `dev.lekalo.transport-mcp@1.3.7`)
declares a consumer application's Model Context Protocol (MCP) tools and binds
each `(server, name)` tool identity to a semantic Model `command` or `query`.

This attachment models a consumer application's MCP API; it is separate from
Lekalo's own MCP server ([`lekalo mcp`](mcp.md), issue #33).

## Canonical home and compatibility

- Canonical per-project path: `lekalo/transport-mcp.yaml` (optional).
- Projects without `lekalo/transport-mcp.yaml` preserve existing HTTP-only
  Model, IR, `transport-http`, `validate`, `diff`, `impact`, and `context`
  contracts byte-for-byte.
- One semantic Model `command` or `query` can simultaneously be exposed via
  an HTTP `endpoint` + `lekalo/transport.yaml` (`transport-http`) and via one
  or more MCP tools in `lekalo/transport-mcp.yaml` with independent wire
  schemas and transport identities.

## Document shape

```json
{
  "schemaVersion": "lekalo/transport-mcp/v1.3.7",
  "identity": "dev.lekalo.transport-mcp@1.3.7",
  "attachmentRevision": "1.3.7",
  "projectId": "planner",
  "modelRef": { "modelVersion": "1.3.6", "digest": "sha256:..." },
  "irRef": { "identity": "dev.lekalo.ir@1.3.6", "digest": "sha256:..." },
  "servers": [
    { "id": "planner_mcp", "surface": "mcp/tools/v1", "title": "Planner MCP" }
  ],
  "tools": [
    {
      "server": "planner_mcp",
      "name": "focus_task",
      "invokes": "planner.focus_task",
      "inputSchema": {
        "type": "object",
        "properties": {
          "task_id": { "type": "string", "minLength": 1 }
        },
        "required": ["task_id"],
        "additionalProperties": false
      },
      "inputBindings": [
        { "wire": "task_id", "field": "input.task_id", "required": true }
      ],
      "result": {
        "structured": {
          "schema": {
            "type": "object",
            "properties": {
              "task_id": { "type": "string" }
            },
            "required": ["task_id"],
            "additionalProperties": false
          },
          "bindings": [
            { "wire": "task_id", "field": "output.task_id" }
          ]
        },
        "content": [
          { "kind": "text", "mimeType": "text/plain", "field": "output.task_id" }
        ],
        "errors": [
          { "error": "planner.task_not_found", "isError": true, "code": "TASK_NOT_FOUND" }
        ]
      },
      "auth": {
        "actor": "identity.user",
        "roles": ["member"],
        "policyRef": "planner.focus_owner_only"
      }
    }
  ]
}
```

## Bounded JSON Schema subset

`inputSchema` and `result.structured.schema` admit only a provable, closed,
bounded JSON Schema subset:

- Root must be `type: "object"` with explicit `properties` and
  `additionalProperties: false`.
- Allowed primitive `type` values: `object`, `array`, `string`, `integer`,
  `number`, `boolean`, `null`.
- Allowed keywords: `type`, `properties`, `required`, `additionalProperties`
  (`false`), `items`, `enum`, `const`, `minLength`, `maxLength`, `minimum`,
  `maximum`, `minItems`, `maxItems`, `format` (`date-time`, `date`, `uuid`,
  `email`, `uri`), `description`, `default`.
- Unknown or unsupported schema constructs (`$ref`, `$defs`, `allOf`, `anyOf`,
  `oneOf`, `not`, `if`/`then`/`else`, `patternProperties`, `pattern`, union
  `type` arrays, custom keywords) explicitly refuse with
  `transport.capability-unsatisfied` (`schema-construct-unsupported`) and never
  degrade to unconstrained success. Unconstrained schemas (`{}`, missing `type`,
  `additionalProperties: true`, `array` without `items`) refuse with
  `transport.contract-invalid` (`schema-unconstrained`).

## CLI commands and analysis integration

- `lekalo transport mcp validate <PATH> [--project DIR] [--errors FILE] [--query-model FILE] [--authorization FILE] [--strict]`
- `lekalo transport mcp inspect <PATH> --server <SERVER> --tool <TOOL> [--project DIR]`
- `lekalo transport mcp diff <BASE> <CANDIDATE>`
- `lekalo transport mcp impact <BASE> <CANDIDATE> [--project DIR]`

When `lekalo/transport-mcp.yaml` is present in a project:

- `lekalo validate` (and `--strict`) validates the MCP transport attachment
  against the compiled Model, IR, error registry, query model, and
  authorization document.
- `lekalo diff` classifies tool renames, schema narrowing/relaxation, binding,
  result, and auth changes in `mcpTransport`.
- `lekalo impact` reports affected MCP tools, sibling HTTP endpoints, and
  native-binding freshness in `mcpTransport`.
- `lekalo context` reports matching MCP tool contracts and native-binding
  freshness for queried semantic operations in `mcpTransport` and the Markdown
  `## MCP Transport` section.
- Freshness links each tool's `nativeBinding` (defaulting to `invokes`) to its
  recorded binding in `.lekalo/observed/` (`current`, `stale`, `unknown`,
  `unbound`).
