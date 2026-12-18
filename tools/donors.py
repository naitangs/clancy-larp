"""Makes the supporters list the launcher shows (donors.txt).

Reads the messages received on the donation page through the LivePix API
(client credentials of the project's own account, scope messages:read; the
id and secret come from LIVEPIX_CLIENT_ID / LIVEPIX_CLIENT_SECRET), adds up
what each name gave, and writes every name, by amount, one a line:

    <amount in cents>\t<name>\t<latest message>

Messages the LivePix moderation flagged are left out, and so are the names in
tools/donors-hidden.txt (one a line, case ignored). The words in
tools/donors-masked.txt are shown as their first letter and asterisks. Donations made by PIX straight
to the project's account, outside the donation page, are in tools/donors-pix.txt
(`<date>\t<amount in cents>\t<name>`, one a line) and count the same, and so do the
donations on the Ko-fi page, in tools/donors-kofi.txt (`<date>\t<amount in BRL cents>\t<name>\t<amount
as given>`, the real's value of the day). A message with a link or a command in it is written
empty; the launcher checks the same again.

    python tools/donors.py OUT.txt
    python tools/donors.py kofi DATE AMOUNT CURRENCY NAME   (adds a Ko-fi donation, in reais)
"""

import datetime
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

TOKEN_URL = "https://oauth.livepix.gg/oauth2/token"
MESSAGES_URL = "https://api.livepix.gg/v2/messages"
AGENT = "clancy-donors/1"
# Every supporter is listed (a bound only against a runaway page).
MOST = 500
PAGE = 100
MAX_PAGES = 500
NAME_CHARS = 24
MESSAGE_CHARS = 60

LINKY = re.compile(
    r"(://|^www\.|@|discord\.gg|t\.me/|\.(com|net|org|gg|io|xyz|br|ru|me|ly|to|sh|ps1)(\W|$))",
    re.IGNORECASE,
)
COMMANDS = {"iex", "irm", "iwr", "powershell", "pwsh", "cmd", "curl"}


def post_form(url, fields):
    data = urllib.parse.urlencode(fields).encode()
    req = urllib.request.Request(url, data=data, headers={"User-Agent": AGENT})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


def get_json(url, token):
    req = urllib.request.Request(
        url, headers={"Authorization": f"Bearer {token}", "User-Agent": AGENT, "Accept": "application/json"}
    )
    for attempt in range(4):
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code == 429 and attempt < 3:
                time.sleep(30)
                continue
            raise


def token():
    got = post_form(
        TOKEN_URL,
        {
            "grant_type": "client_credentials",
            "client_id": os.environ["LIVEPIX_CLIENT_ID"],
            "client_secret": os.environ["LIVEPIX_CLIENT_SECRET"],
            "scope": "messages:read",
        },
    )
    return got["access_token"]


def messages(tok):
    for page in range(1, MAX_PAGES + 1):
        query = urllib.parse.urlencode({"page": page, "limit": PAGE, "currency": "BRL"})
        data = get_json(f"{MESSAGES_URL}?{query}", tok).get("data") or []
        yield from data
        if len(data) < PAGE:
            return


def plain(text):
    text = "".join(" " if ord(c) < 32 or 0x7F <= ord(c) < 0xA0 else c for c in text or "")
    return " ".join(text.split())


def cut(text, most):
    return text if len(text) <= most else text[: most - 1].rstrip() + "…"


def risky(word):
    tokens = re.split(r"[^\w]+", word.lower())
    return bool(LINKY.search(word)) or any(t in COMMANDS or t.startswith("invoke") for t in tokens)


def masked_words():
    """The words of tools/donors-masked.txt (one a line, `#` comments)."""
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "donors-masked.txt")
    try:
        with open(path, encoding="utf-8") as f:
            return [l.strip() for l in f if l.strip() and not l.startswith("#")]
    except FileNotFoundError:
        return []


def mask(text):
    """`text` with each word of donors-masked.txt as its first letter and asterisks."""
    for word in masked_words():
        text = re.sub(rf"\b{re.escape(word)}\b", lambda m: m.group()[0] + "*" * (len(m.group()) - 1), text, flags=re.IGNORECASE)
    return text


def clean_name(name):
    return cut(" ".join(w for w in plain(mask(name)).split() if not LINKY.search(w)), NAME_CHARS)


def clean_message(message):
    message = plain(mask(message or ""))
    if any(risky(w) for w in message.split()):
        return ""
    return cut(message, MESSAGE_CHARS)


def hidden_names():
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "donors-hidden.txt")
    try:
        with open(path, encoding="utf-8") as f:
            return {l.strip().casefold() for l in f if l.strip() and not l.startswith("#")}
    except FileNotFoundError:
        return set()


def listed_donations(file_name, columns):
    """The donations in a tools/ file, as the page's messages are (no message)."""
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), file_name)
    try:
        with open(path, encoding="utf-8") as f:
            lines = [l.rstrip("\n") for l in f if l.strip() and not l.startswith("#")]
    except FileNotFoundError:
        return []
    out = []
    for line in lines:
        parts = line.split("\t")
        if len(parts) != columns or not parts[1].strip().isdigit():
            print(f"{file_name}: a line not read: {line!r}")
            continue
        out.append({"createdAt": parts[0].strip(), "amount": int(parts[1]), "username": parts[2], "message": ""})
    return out


def pix_donations():
    return listed_donations("donors-pix.txt", 3)


def kofi_donations():
    return listed_donations("donors-kofi.txt", 4)


RATES_URL = "https://api.frankfurter.app/{date}?from={currency}&to=BRL"


def add_kofi(date, amount, currency, name):
    """Appends a Ko-fi donation to tools/donors-kofi.txt, in reais at that day's reference rate."""
    datetime.date.fromisoformat(date)
    currency = currency.upper()
    value = float(amount.replace(",", "."))
    if currency == "BRL":
        rate = 1.0
    else:
        url = RATES_URL.format(date=date, currency=urllib.parse.quote(currency))
        req = urllib.request.Request(url, headers={"User-Agent": AGENT})
        with urllib.request.urlopen(req, timeout=30) as r:
            rate = json.load(r)["rates"]["BRL"]
    cents = round(value * rate * 100)
    name = name.replace("\t", " ").strip()
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "donors-kofi.txt")
    with open(path, "a", encoding="utf-8", newline="\n") as f:
        f.write(f"{date}\t{cents}\t{name}\t{value:.2f} {currency}\n")
    print(f"{name}: {value:.2f} {currency} = R$ {cents / 100:.2f} (rate {rate})")


def ranking(items, hidden):
    by_name = {}
    for m in items:
        if m.get("flagged"):
            continue
        name = clean_name(m.get("username") or "")
        cents = m.get("amount") or 0
        if not name or not isinstance(cents, int) or cents <= 0 or name.casefold() in hidden:
            continue
        entry = by_name.setdefault(name.casefold(), {"name": name, "cents": 0, "at": "", "message": ""})
        entry["cents"] += cents
        at = m.get("createdAt") or ""
        if at >= entry["at"]:
            entry["at"] = at
            entry["message"] = clean_message(m.get("message") or "")
    return sorted(by_name.values(), key=lambda e: (-e["cents"], e["name"].casefold()))[:MOST]


def main():
    if sys.argv[1] == "kofi":
        add_kofi(*sys.argv[2:6])
        return
    out = sys.argv[1]
    top = ranking(list(messages(token())) + pix_donations() + kofi_donations(), hidden_names())
    stamp = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%MZ")
    lines = [f"# supporters of Clancy, by amount; updated {stamp}"]
    lines += [f"{e['cents']}\t{e['name']}\t{e['message']}" for e in top]
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    print(f"{len(top)} supporters written")


if __name__ == "__main__":
    main()
