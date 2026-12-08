"""
providers/llm/ollama.py — Ollama 本地 LLM Provider
====================================================
连接本地运行的 Ollama 服务，支持工具调用（native + text-based fallback）。
"""

from __future__ import annotations

import json
import logging
from typing import Any, AsyncIterator, Dict, List, Optional

from .base import BaseLLMProvider, Message, ProviderConfig

logger = logging.getLogger(__name__)


class OllamaProvider(BaseLLMProvider):

    provider_name    = "ollama"
    supports_tools   = True
    supports_thinking = False
    local            = True

    DEFAULT_URL = "http://localhost:11434"

    def __init__(self, config: ProviderConfig):
        super().__init__(config)
        from aria_code.providers.ollama_models import ollama_base_url
        self.base_url = ollama_base_url({"ollama_base_url": config.base_url})
        self.model    = config.model or "qwen2.5:7b"

    async def is_available(self) -> bool:
        """探测 Ollama 服务是否在线"""
        import urllib.request
        for url in [self.base_url,
                    self.base_url.replace("localhost", "127.0.0.1")]:
            try:
                urllib.request.urlopen(f"{url}/api/tags", timeout=2).close()
                return True
            except Exception:
                continue
        return False

    async def list_models(self) -> List[str]:
        """返回已安装的模型列表"""
        import urllib.request
        import json as _json
        try:
            with urllib.request.urlopen(f"{self.base_url}/api/tags", timeout=3) as r:
                data = _json.loads(r.read())
                return [m["name"] for m in data.get("models", [])]
        except Exception:
            return []

    async def stream(
        self,
        messages: List[Message],
        tools: Optional[List[Dict]] = None,
        temperature: Optional[float] = None,
        max_tokens: Optional[int] = None,
        cancel_event=None,
    ) -> AsyncIterator[Dict[str, Any]]:
        import aiohttp

        from aria_code.providers.ollama_models import resolve_model_async
        try:
            model = await resolve_model_async(self.base_url, self.model)
        except ValueError as exc:
            yield {"type": "error", "message": str(exc)}
            return

        temp     = temperature if temperature is not None else self.config.temperature
        n_tokens = max_tokens  if max_tokens  is not None else self.config.max_tokens

        payload = {
            "model":   model,
            "messages": [{"role": m.role, "content": m.content} for m in messages],
            "stream":  True,
            "options": {"temperature": temp, "num_predict": n_tokens, "num_ctx": 32768},
        }
        if tools:
            # 只有支持 native tool call 的模型才注入（其他走 text-based 解析）
            payload["tools"] = tools

        url = f"{self.base_url}/api/chat"
        try:
            async with aiohttp.ClientSession(trust_env=True) as sess:
                async with sess.post(
                    url, json=payload,
                    timeout=aiohttp.ClientTimeout(total=self.config.timeout)
                ) as resp:
                    if resp.status != 200:
                        body = await resp.text()
                        yield {"type": "error",
                               "message": f"Ollama HTTP {resp.status}: {body[:200]}"}
                        return

                    saw_tool_call = False
                    content_parts: List[str] = []
                    allowed = set()
                    for tool in tools or []:
                        fn = tool.get("function", tool) if isinstance(tool, dict) else {}
                        if isinstance(fn, dict) and fn.get("name"):
                            allowed.add(fn["name"])

                    async for raw in resp.content:
                        if cancel_event and cancel_event.is_set():
                            return
                        line = raw.decode("utf-8", errors="ignore").strip()
                        if not line:
                            continue
                        try:
                            data = json.loads(line)
                        except json.JSONDecodeError:
                            continue

                        # Native tool calls
                        tc_list = (data.get("message") or {}).get("tool_calls") or []
                        for tc in tc_list:
                            fn = tc.get("function") or {}
                            args = fn.get("arguments", {})
                            if isinstance(args, str):
                                try:
                                    args = json.loads(args)
                                except json.JSONDecodeError:
                                    args = {"_raw": args}
                            saw_tool_call = True
                            yield {"type": "tool_call",
                                   "name": fn.get("name", ""),
                                   "arguments": args}

                        # Text token
                        token = (data.get("message") or {}).get("content", "")
                        if token:
                            content_parts.append(token)
                            if not tools:
                                yield {"type": "token", "text": token}

                        if data.get("done"):
                            # qwen2.5-coder often puts tool calls in content instead
                            # of tool_calls (ollama/ollama#12174). Promote when the
                            # request declared tools and no structured calls arrived.
                            if tools and not saw_tool_call:
                                promoted = _promote_tool_calls("".join(content_parts), allowed)
                                if promoted:
                                    for name, args in promoted:
                                        yield {"type": "tool_call", "name": name, "arguments": args}
                                else:
                                    text = "".join(content_parts)
                                    if text:
                                        yield {"type": "token", "text": text}
                            elif tools and saw_tool_call:
                                pass  # content was tool-call noise; skip tokens
                            yield {"type": "done"}
                            return

        except aiohttp.ClientConnectorError as e:
            yield {"type": "error",
                   "message": f"Ollama 连接失败 ({self.base_url}): {e}"}
        except Exception as e:
            yield {"type": "error", "message": f"Ollama 错误: {e}"}

def _json_objects(text: str):
    """Yield top-level JSON values found in text (concatenated objects too)."""
    dec = json.JSONDecoder()
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch in "{[":
            try:
                obj, end = dec.raw_decode(text, i)
                yield obj
                i = end
                continue
            except Exception:
                pass
        i += 1


def _parse_call_obj(obj, names):
    if not isinstance(obj, dict):
        return None
    if isinstance(obj.get("function"), dict):
        return _parse_call_obj(obj["function"], names)
    name = obj.get("name") or obj.get("function")
    if not isinstance(name, str) or (names and name not in names):
        return None
    if "arguments" not in obj and "parameters" not in obj:
        return None
    args = obj.get("arguments", obj.get("parameters", {}))
    if isinstance(args, str):
        try:
            args = json.loads(args)
        except Exception:
            args = {"_raw": args}
    if args is None:
        args = {}
    if not isinstance(args, dict):
        return None
    return name, args


def _promote_tool_calls(text: str, names):
    """Promote bare/XML/fenced tool-call JSON from assistant content.

    qwen2.5-coder on Ollama often emits tool calls in message.content instead of
    structured tool_calls (ollama/ollama#12174).
    """
    if not text or not text.strip():
        return []
    import re
    s = text.strip()
    blocks = re.findall(r"<tool_call>\s*(.*?)\s*</tool_call>", s, re.S)
    if not blocks:
        fences = re.findall(r"```(?:json)?\s*(.*?)```", s, re.S)
        blocks = fences if fences else [s]
    calls = []
    for block in blocks:
        for obj in _json_objects(block.strip()):
            items = obj if isinstance(obj, list) else [obj]
            for item in items:
                parsed = _parse_call_obj(item, names)
                if parsed:
                    calls.append(parsed)
    return calls
