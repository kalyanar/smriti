#!/usr/bin/env python3
"""Erase a deployed store through an OAuth sign-in with admin scope: live_erase.py ORIGIN SECRET_FILE"""
import asyncio, sys
sys.path.insert(0, __import__("os").path.dirname(__file__))
import mcp
from parity import *
async def main(origin, secret):
    out = []
    from mcp.client.auth import OAuthClientProvider
    from mcp.shared.auth import OAuthClientMetadata
    br = Browser(origin, secret)
    meta = OAuthClientMetadata(client_name="live-erase", redirect_uris=["http://localhost:9/callback"], grant_types=["authorization_code", "refresh_token"], response_types=["code"], scope="smriti:read smriti:write smriti:admin", token_endpoint_auth_method="none")
    p = OAuthClientProvider(server_url=origin + "/mcp", client_metadata=meta, storage=Store(), redirect_handler=br.redirect, callback_handler=br.callback)
    async with mcp.Client(origin + "/mcp", auth=p) as c:
        r = await c.call_tool("memory_erase", {"confirm": "erase everything"}); print("erase:", r.structured_content)
asyncio.run(main(sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()))
