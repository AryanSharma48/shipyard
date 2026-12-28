export const EVAL_CONFIG_FILENAME = 'shipyard.eval.json';

export const MINIMAL_EVAL_CONFIG_TEMPLATE = `{
  "min_pass_rate": 0.8,
  "timeout_ms": 10000,
  "cases": [
    {
      "name": "Status endpoint returns ok",
      "method": "GET",
      "path": "/api/status",
      "headers": { "Accept": "application/json" },
      "expect_status": 200,
      "max_latency_ms": 800,
      "expect_contains": ["ok"],
      "expect_not_contains": ["error"],
      "expect_json_path": { "status": "ok" }
    }
  ]
}`;
