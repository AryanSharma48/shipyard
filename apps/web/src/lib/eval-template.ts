export const EVAL_CONFIG_FILENAME = 'shipyard.eval.json';

export const MINIMAL_EVAL_CONFIG_TEMPLATE = `{
  "min_pass_rate": 0.8,
  "timeout_ms": 15000,
  "judge": {
    "api_key_env": "JUDGE_API_KEY",
    "base_url": "https://api.openai.com/v1",
    "model": "gpt-4o-mini",
    "min_score": 0.75
  },
  "cases": [
    {
      "name": "Refund policy RAG answer",
      "method": "POST",
      "path": "/api/chat",
      "body": { "message": "I bought this 45 days ago, can I get a full refund?" },
      "response_path": "reply",
      "expect_criteria": "Politely declines the refund because it is past 30 days and offers store credit.",
      "context": [
        "Full refunds are only available within 30 days of purchase.",
        "After 30 days, customers may receive store credit instead."
      ],
      "max_latency_ms": 4000
    }
  ]
}`;
