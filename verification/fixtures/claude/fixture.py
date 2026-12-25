"""Common harnctl invocation with optional disposable verification receipts."""
from pathlib import Path
import sys
import json
from http.server import BaseHTTPRequestHandler

binary = Path(sys.argv[1]).resolve(strict=True)
harnctl = [str(binary), "claude"]
if len(sys.argv) > 2:
    harnctl.append(f"--trace={Path(sys.argv[2]).resolve(strict=True)}")

requests = []


def is_title_request(body):
    """Claude can send a separate structured title request containing the prompt."""
    schema = body.get("output_config", {}).get("format", {}).get("schema", {})
    return set(schema.get("properties", {})) == {"title"} and not body.get("tools")


class Messages(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def tool_request(self, body):
        return None

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        requests.append(body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def event(kind, **fields):
            data = json.dumps(dict(type=kind, **fields))
            self.wfile.write(f"event: {kind}\ndata: {data}\n\n".encode())

        event("message_start", message=dict(id="msg_test", type="message", role="assistant",
              model=body["model"], content=[], usage=dict(input_tokens=8, output_tokens=0)))
        tool = self.tool_request(body)
        if tool:
            name, payload = tool
            event("content_block_start", index=0, content_block=dict(
                type="tool_use", id="toolu_probe", name=name, input={}))
            event("content_block_delta", index=0, delta=dict(
                type="input_json_delta", partial_json=json.dumps(payload)))
        else:
            event("content_block_start", index=0, content_block=dict(type="text", text=""))
            event("content_block_delta", index=0, delta=dict(type="text_delta", text="local-ok"))
        event("content_block_stop", index=0)
        event("message_delta", delta=dict(stop_reason="tool_use" if tool else "end_turn", stop_sequence=None),
              usage=dict(output_tokens=1))
        event("message_stop")


def hook_receipt(event):
    return dict(harness="claude", namespace="hooks", event="hook." + event["hook_event_name"])


def observe_hook(event):
    if len(sys.argv) > 2:
        with Path(sys.argv[2]).open("a") as out:
            print(json.dumps(hook_receipt(event)), file=out)


def hook_observer():
    """Record the native event at the handler, before any response is returned."""
    if len(sys.argv) <= 2:
        return ""
    import inspect
    path = str(Path(sys.argv[2]).resolve(strict=True))
    return inspect.getsource(hook_receipt) + f"""
with open({path!r}, "a") as out:
    print(json.dumps(hook_receipt(event)), file=out)
"""
