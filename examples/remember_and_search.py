"""Add notes, import a chat and ask a question, with the official MCP Python SDK (pip install mcp, version 2).

    smriti serve --db demo.db &                    # keyword search; add --ollama for meaning search and answers
    SMRITI_URL=http://127.0.0.1:8787/mcp SMRITI_TOKEN=$(cat demo.db.token) python examples/remember_and_search.py
"""
import asyncio, json, os, pathlib
import httpx2 as httpx  # the SDK's HTTP client
import mcp

URL = os.environ.get("SMRITI_URL", "http://127.0.0.1:8787/mcp")
TOKEN = os.environ["SMRITI_TOKEN"]
CHAT = pathlib.Path(__file__).with_name("whatsapp-sample.txt")


class Bearer(httpx.Auth):
    def __init__(self, token):
        self.token = token

    def auth_flow(self, request):
        request.headers["Authorization"] = f"Bearer {self.token}"
        yield request


async def tool(client, name, **args):
    result = await client.call_tool(name, args)
    if result.is_error:
        return {"error": result.content[0].text}
    return result.structured_content


async def main():
    async with mcp.Client(URL, auth=Bearer(TOKEN)) as session:

        # 1. add notes in one call (up to 100)
        added = await tool(session, "memory_remember", notes=[
            {"text": "Meera prefers green tea over coffee"},
            {"text": "The broadband bill is due on the 5th of every month, about 899 rupees"},
        ])
        print("remembered:", added["stored"], "notes")

        # 2. import a WhatsApp export; sending the same file again adds nothing
        chat = CHAT.read_text()
        first = await tool(session, "memory_import_chat", text=chat, me="Ravi")
        again = await tool(session, "memory_import_chat", text=chat, me="Ravi")
        print("chat import:", first["added"], "added; again:", again["added"], "added")

        # 3. search (keyword always; by meaning too when an embedding model is set)
        hits = await tool(session, "memory_search", query="homestay advance", limit=3)
        for h in hits["hits"]:
            print("hit:", h["text"])

        # 4. ask a question: a cited answer, or a plain message when no chat model is set
        answer = await tool(session, "memory_answer", question="How much is the homestay advance and by when?")
        print("answer:", json.dumps(answer, ensure_ascii=False)[:300])


asyncio.run(main())
