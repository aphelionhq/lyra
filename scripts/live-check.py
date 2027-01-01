#!/usr/bin/env python3
"""Drive a running Lyra through its companion API and check that the player follows.

Usage: LYRA_TOKEN=... scripts/live-check.py
"""
import json
import os
import sys
import time
import urllib.error
import urllib.request

API = "http://127.0.0.1:9863/api/v1"
TOKEN = os.environ.get("LYRA_TOKEN") or sys.exit("Set LYRA_TOKEN to a companion token")


def call(path, body=None, token=TOKEN):
    request = urllib.request.Request(API + path, json.dumps(body).encode() if body else None)
    request.add_header("content-type", "application/json")
    if token:
        request.add_header("authorization", token)
    try:
        with urllib.request.urlopen(request, timeout=10) as response:
            text = response.read()
            return response.status, json.loads(text) if text else None
    except urllib.error.HTTPError as error:
        return error.code, json.loads(error.read() or b"null")


def command(name, data=None):
    time.sleep(0.6)  # two commands a second are allowed
    status, body = call("/command", {"command": name} | ({} if data is None else {"data": data}))
    assert status == 204, (name, status, body)


def wait_for(what, check, limit=30):
    end = time.time() + limit
    while True:
        time.sleep(5.1)  # one state request per five seconds is allowed
        status, state = call("/state")
        assert status == 200, (status, state)
        if check(state):
            print("ok  ", what)
            return state
        if time.time() > end:
            sys.exit(f"FAIL {what}: player={ {k: v for k, v in state['player'].items() if k != 'queue'} } video={state['video']}")


assert call("/state", token=None)[0] == 401
print("ok   state needs a token")
command("mute")
command("changeVideo", {"videoId": "dQw4w9WgXcQ", "playlistId": "RDAMVMdQw4w9WgXcQ"})  # with its radio, so there is a next song
first = wait_for("a song plays with full metadata", lambda s: s["player"]["trackState"] == 1 and s["video"] and s["video"]["metadataFilled"], limit=180)  # ads come first
print("     ", first["video"]["title"], "-", first["video"]["author"], "| queue", len(first["player"]["queue"]["items"]))
command("setVolume", 30)
command("seekTo", 60)
command("repeatMode", 1)
wait_for("volume, seek and repeat follow", lambda s: s["player"]["volume"] == 30 and s["player"]["videoProgress"] >= 60 and s["player"]["queue"]["repeatMode"] == 1)
command("pause")
wait_for("pause", lambda s: s["player"]["trackState"] == 0)
command("next")
wait_for("next song", lambda s: s["video"]["id"] != first["video"]["id"] and s["player"]["trackState"] == 1, limit=180)
