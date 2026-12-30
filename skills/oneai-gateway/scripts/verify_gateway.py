#!/usr/bin/env python3
"""Zero-dependency verifier for One AI Company Gateway setups (CLI & App).

Reads the gateway key from environment variables (never CLI flags) to keep secrets
out of shell history and process listings:
  ONEAI_GATEWAY_API_KEY, ONEAI_API_KEY, ANTHROPIC_AUTH_TOKEN, OPENAI_API_KEY, GEMINI_API_KEY

Examples:
  # Zero-cost reachability + auth + allowed models check:
  ONEAI_GATEWAY_API_KEY="oneai_gw_..." python3 verify_gateway.py --check all

  # Optional tiny live smoke test (spends a few tokens on your provider account):
  ONEAI_GATEWAY_API_KEY="oneai_gw_..." python3 verify_gateway.py --smoke anthropic --model claude-haiku-5-5
  ONEAI_GATEWAY_API_KEY="oneai_gw_..." python3 verify_gateway.py --smoke openai --model gpt-5-mini
  ONEAI_GATEWAY_API_KEY="oneai_gw_..." python3 verify_gateway.py --smoke gemini --model gemini-3.8-flash
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

DEFAULT_BASE_URL = "https://ofch.oneai.company"
KEY_ENV_PRIORITY = (
    "ONEAI_GATEWAY_API_KEY",
    "ONEAI_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
)
DEFAULT_SMOKE_MODELS = {
    "anthropic": "claude-haiku-5-5",
    "openai": "gpt-5-mini",
    "gemini": "gemini-3.8-flash",
}


def mask_key(key: str) -> str:
    clean = key.strip()
    if len(clean) <= 12:
        return "***"
    return f"{clean[:12]}..."


def resolve_key() -> tuple[str, str]:
    for env_name in KEY_ENV_PRIORITY:
        val = (os.environ.get(env_name) or "").strip()
        if val:
            return val, env_name
    return "", ""


def diagnose_http_error(status: int, body_text: str, *, provider: str = "") -> str:
    low = body_text.lower()
    if status == 401:
        hint = "Missing, mistyped, or revoked gateway key."
        if provider == "gemini" and os.environ.get("GOOGLE_API_KEY"):
            hint += " Note: GOOGLE_API_KEY is set in your env and overrides GEMINI_API_KEY in Google GenAI SDK — unset GOOGLE_API_KEY."
        return hint
    if status == 402:
        return "Workspace has no active Developer Seat or App Gateway subscription. Activate a plan in Billing & Vault."
    if status == 403:
        if "auto" in low and "endpoint" in low:
            return "Virtual Auto alias used on the wrong provider endpoint (use claude-auto on Anthropic, gemini-auto on Gemini, openai-auto on OpenAI)."
        if "policy" in low or "allowed_models" in low:
            return "Model is disabled by org policy. Open Billing & Vault and save provider settings (or pick a model listed by --check models)."
        return "Forbidden: check the key's Client/Provider Scope and org allowed_models policy."
    if status == 404:
        return "Endpoint not found. Ensure Anthropic and Gemini base URLs do NOT include /v1 or /v1beta, and OpenAI base URL ends with /v1."
    if status == 405:
        return "Method not allowed. If using Google GenAI SDK, remove vertexai=True and set GOOGLE_GENAI_USE_VERTEXAI=FALSE."
    if status == 429:
        if "concurrency" in low or "rpm" in low or "key_type" in low or "cli" in low:
            return "Developer CLI key concurrency/RPM/monthly limit reached. Production backends must use an App Service Key (key_type='app')."
        return "Daily or monthly spend cap reached (request was blocked before hitting provider, so it cost $0). Raise cap in Billing & Vault."
    if status >= 500:
        return "Upstream or gateway 5xx error. Verify your provider credentials in Billing & Vault (Test connection) and retry."
    return f"Unexpected HTTP {status}."


def http_json(
    method: str,
    url: str,
    *,
    headers: dict[str, str] | None = None,
    payload: dict[str, Any] | None = None,
    timeout: float = 20.0,
) -> tuple[int, dict[str, str], str]:
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    req_headers = {"Accept": "application/json", "User-Agent": "oneai-gateway-skill-verifier/1.0"}
    if payload is not None:
        req_headers["Content-Type"] = "application/json"
    if headers:
        req_headers.update(headers)
    req = urllib.request.Request(url, data=data, headers=req_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            resp_headers = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status, resp_headers, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as err:
        resp_headers = {k.lower(): v for k, v in err.headers.items()} if err.headers else {}
        body = err.read().decode("utf-8", errors="replace")
        return err.code, resp_headers, body


def check_health(base_url: str, timeout: float) -> dict[str, Any]:
    url = f"{base_url}/health"
    try:
        status, _, body = http_json("GET", url, timeout=timeout)
    except Exception as exc:
        return {"ok": False, "url": url, "error": f"Network/TLS error: {exc}"}
    return {
        "ok": 200 <= status < 300,
        "status": status,
        "url": url,
        "detail": body[:200].strip(),
    }


def check_models(base_url: str, api_key: str, timeout: float) -> dict[str, Any]:
    url = f"{base_url}/v1/models"
    try:
        status, _, body = http_json(
            "GET",
            url,
            headers={"Authorization": f"Bearer {api_key}"},
            timeout=timeout,
        )
    except Exception as exc:
        return {"ok": False, "url": url, "error": f"Network/TLS error: {exc}"}

    if not (200 <= status < 300):
        return {
            "ok": False,
            "status": status,
            "url": url,
            "diagnosis": diagnose_http_error(status, body),
            "detail": body[:300].strip(),
        }

    try:
        parsed = json.loads(body)
        ids = [str(item.get("id")) for item in (parsed.get("data") or []) if isinstance(item, dict) and item.get("id")]
    except Exception:
        ids = []
    auto_aliases = [m for m in ids if m.endswith("-auto")]
    return {
        "ok": True,
        "status": status,
        "url": url,
        "model_count": len(ids),
        "auto_aliases": auto_aliases,
        "sample_models": ids[:12],
    }


def run_smoke(base_url: str, api_key: str, provider: str, model: str, client_tag: str, timeout: float) -> dict[str, Any]:
    if provider == "anthropic":
        url = f"{base_url}/v1/messages"
        headers = {
            "Authorization": f"Bearer {api_key}",
            "anthropic-version": "2023-06-01",
            "X-OneAI-Client": client_tag,
        }
        payload: dict[str, Any] = {
            "model": model,
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "Reply with OK."}],
        }
    elif provider == "openai":
        url = f"{base_url}/v1/responses"
        headers = {
            "Authorization": f"Bearer {api_key}",
            "X-OneAI-Client": client_tag,
        }
        payload = {
            "model": model,
            "input": "Reply with OK.",
            "max_output_tokens": 16,
        }
    elif provider == "gemini":
        safe_model = urllib.parse.quote(model, safe="/._-")
        url = f"{base_url}/v1beta/models/{safe_model}:generateContent"
        headers = {
            "x-goog-api-key": api_key,
            "X-OneAI-Client": client_tag,
        }
        payload = {
            "contents": [{"role": "user", "parts": [{"text": "Reply with OK."}]}],
            "generationConfig": {"maxOutputTokens": 16},
        }
    else:
        return {"ok": False, "error": f"Unsupported smoke provider: {provider}"}

    try:
        status, resp_headers, body = http_json("POST", url, headers=headers, payload=payload, timeout=timeout)
    except Exception as exc:
        return {"ok": False, "provider": provider, "model": model, "url": url, "error": f"Network/TLS error: {exc}"}

    oneai_headers = {k: v for k, v in resp_headers.items() if k.startswith("x-oneai-")}
    if not (200 <= status < 300):
        return {
            "ok": False,
            "provider": provider,
            "model": model,
            "status": status,
            "url": url,
            "oneai_headers": oneai_headers,
            "diagnosis": diagnose_http_error(status, body, provider=provider),
            "detail": body[:400].strip(),
        }

    reply_preview = ""
    try:
        data = json.loads(body)
        if provider == "anthropic":
            blocks = data.get("content") or []
            reply_preview = " ".join(str(b.get("text") or "") for b in blocks if isinstance(b, dict)).strip()
        elif provider == "openai":
            reply_preview = str(data.get("output_text") or "").strip()
            if not reply_preview:
                for item in data.get("output") or []:
                    for part in (item.get("content") or []) if isinstance(item, dict) else []:
                        if isinstance(part, dict) and part.get("text"):
                            reply_preview += str(part["text"])
                reply_preview = reply_preview.strip()
        elif provider == "gemini":
            cands = data.get("candidates") or []
            if cands and isinstance(cands[0], dict):
                parts = ((cands[0].get("content") or {}).get("parts")) or []
                reply_preview = " ".join(str(p.get("text") or "") for p in parts if isinstance(p, dict)).strip()
    except Exception:
        reply_preview = ""

    return {
        "ok": True,
        "provider": provider,
        "model": model,
        "status": status,
        "url": url,
        "resolved_model": oneai_headers.get("x-oneai-resolved-model") or model,
        "oneai_headers": oneai_headers,
        "reply_preview": reply_preview[:120],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify One AI Company Gateway connectivity, auth, and routing.")
    parser.add_argument(
        "--base-url",
        default=os.environ.get("ONEAI_GATEWAY_BASE_URL", DEFAULT_BASE_URL),
        help=f"Gateway base URL without /v1 or /v1beta (default: {DEFAULT_BASE_URL})",
    )
    parser.add_argument(
        "--check",
        choices=("health", "models", "all"),
        default="all",
        help="Zero-cost verification checks to run (default: all)",
    )
    parser.add_argument(
        "--smoke",
        choices=("anthropic", "openai", "gemini"),
        default=None,
        help="Optional tiny live request to test upstream provider routing (spends a few tokens)",
    )
    parser.add_argument(
        "--model",
        default=None,
        help="Model ID for --smoke (defaults to a small model for the chosen provider)",
    )
    parser.add_argument(
        "--client",
        default="oneai-gateway-skill-check",
        help="Value for X-OneAI-Client header on --smoke requests",
    )
    parser.add_argument("--timeout", type=float, default=20.0, help="HTTP timeout in seconds (default: 20)")
    parser.add_argument("--json", action="store_true", dest="as_json", help="Emit machine-readable JSON")
    args = parser.parse_args()

    base_url = args.base_url.strip().rstrip("/")
    for suffix in ("/v1beta", "/v1"):
        if base_url.endswith(suffix):
            base_url = base_url[: -len(suffix)]

    api_key, key_env = resolve_key()
    results: dict[str, Any] = {
        "base_url": base_url,
        "key_source": key_env or None,
        "key_prefix": mask_key(api_key) if api_key else None,
        "warnings": [],
        "checks": {},
    }

    if os.environ.get("GOOGLE_API_KEY") and os.environ.get("GEMINI_API_KEY"):
        results["warnings"].append(
            "Both GOOGLE_API_KEY and GEMINI_API_KEY are set; Google GenAI SDK prefers GOOGLE_API_KEY (unset it for Gateway Gemini/ADK)."
        )
    if (os.environ.get("GOOGLE_GENAI_USE_VERTEXAI") or "").strip().lower() in ("1", "true", "yes"):
        results["warnings"].append(
            "GOOGLE_GENAI_USE_VERTEXAI is truthy; set GOOGLE_GENAI_USE_VERTEXAI=FALSE when routing Google GenAI/ADK through the Gateway (otherwise HTTP 405)."
        )

    all_ok = True
    if args.check in ("health", "all"):
        res = check_health(base_url, args.timeout)
        results["checks"]["health"] = res
        all_ok = all_ok and bool(res.get("ok"))

    if args.check in ("models", "all"):
        if not api_key:
            results["checks"]["models"] = {
                "ok": False,
                "error": f"No gateway key found in environment ({', '.join(KEY_ENV_PRIORITY)}).",
            }
            all_ok = False
        else:
            res = check_models(base_url, api_key, args.timeout)
            results["checks"]["models"] = res
            all_ok = all_ok and bool(res.get("ok"))

    if args.smoke:
        if not api_key:
            results["checks"]["smoke"] = {
                "ok": False,
                "error": f"No gateway key found in environment ({', '.join(KEY_ENV_PRIORITY)}).",
            }
            all_ok = False
        else:
            model = args.model or DEFAULT_SMOKE_MODELS[args.smoke]
            res = run_smoke(base_url, api_key, args.smoke, model, args.client, args.timeout)
            results["checks"]["smoke"] = res
            all_ok = all_ok and bool(res.get("ok"))

    results["ok"] = all_ok

    if args.as_json:
        print(json.dumps(results, indent=2))
    else:
        print(f"One AI Company Gateway Verification ({base_url})")
        if key_env:
            print(f"  Key: {results['key_prefix']} (from ${key_env})")
        else:
            print("  Key: <none in env>")
        for warn in results["warnings"]:
            print(f"  [WARN] {warn}")
        for name, item in results["checks"].items():
            mark = "PASS" if item.get("ok") else "FAIL"
            status = f" (HTTP {item['status']})" if "status" in item else ""
            print(f"  [{mark}] {name}{status}")
            if name == "models" and item.get("ok"):
                print(f"         Allowed models: {item['model_count']} | Auto aliases: {', '.join(item['auto_aliases']) or 'none'}")
            if name == "smoke" and item.get("ok"):
                print(f"         Provider: {item['provider']} | Requested: {item['model']} | Resolved: {item['resolved_model']}")
                if item.get("reply_preview"):
                    print(f"         Reply: {item['reply_preview']!r}")
            if not item.get("ok"):
                if item.get("diagnosis"):
                    print(f"         Diagnosis: {item['diagnosis']}")
                if item.get("error"):
                    print(f"         Error: {item['error']}")
                elif item.get("detail"):
                    print(f"         Detail: {item['detail']}")

    return 0 if all_ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
