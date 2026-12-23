#!/usr/bin/env python3
"""Regenerate the offline Pipedream / Composio app snapshot used by the online market.

The online market must be searchable before the user has any Pipedream / Composio account, but
both vendors gate their catalog APIs behind credentials. Their public sitemaps list every app
slug without authentication, so this script builds a small `slug -> display name` snapshot from
them. Run it from the repository root whenever the catalog should be refreshed:

    python3 scripts/gen-managed-apps-snapshot.py

Only the standard library and the system `curl` are used (python.org builds on macOS ship without
root certificates, so `urllib` cannot verify TLS there). No credentials are required.
"""

import datetime
import json
import re
import subprocess
import sys
from pathlib import Path

PIPEDREAM_SITEMAP = "https://pipedream.com/sitemap-apps.xml"
COMPOSIO_SITEMAP = "https://composio.dev/toolkits/sitemap.xml"
OUTPUT = Path(__file__).resolve().parent.parent / "crates/botseat-server/src/plugins/managed_apps_snapshot.json"

# Pipedream's sitemap omits a few live apps (their app pages return 200); keep them searchable.
PIPEDREAM_EXTRA_SLUGS = ["slack", "vercel"]

# Composio slugs are concatenated lowercase words and Pipedream slugs are often unbranded, so the
# popular apps get an explicit display name; everything else is title-cased from the slug.
DISPLAY_NAMES = {
    "github": "GitHub",
    "gitlab": "GitLab",
    "gmail": "Gmail",
    "googlesheets": "Google Sheets",
    "google_sheets": "Google Sheets",
    "googlecalendar": "Google Calendar",
    "google_calendar": "Google Calendar",
    "googledrive": "Google Drive",
    "google_drive": "Google Drive",
    "googledocs": "Google Docs",
    "google_docs": "Google Docs",
    "googleslides": "Google Slides",
    "googlemeet": "Google Meet",
    "googletasks": "Google Tasks",
    "googlemaps": "Google Maps",
    "googleanalytics": "Google Analytics",
    "google_analytics": "Google Analytics",
    "youtube": "YouTube",
    "linkedin": "LinkedIn",
    "hubspot": "HubSpot",
    "salesforce": "Salesforce",
    "zendesk": "Zendesk",
    "pagerduty": "PagerDuty",
    "openai": "OpenAI",
    "onedrive": "OneDrive",
    "one_drive": "OneDrive",
    "sharepoint": "SharePoint",
    "share_point": "SharePoint",
    "microsoft_teams": "Microsoft Teams",
    "microsoft_outlook": "Microsoft Outlook",
    "outlook": "Outlook",
    "microsoft_excel": "Microsoft Excel",
    "microsoft_onedrive": "Microsoft OneDrive",
    "microsoft_sharepoint": "Microsoft SharePoint",
    "whatsapp": "WhatsApp",
    "wechat": "WeChat",
    "tiktok": "TikTok",
    "mongodb": "MongoDB",
    "postgresql": "PostgreSQL",
    "postgres": "Postgres",
    "mysql": "MySQL",
    "supabase": "Supabase",
    "clickup": "ClickUp",
    "dropbox": "Dropbox",
    "docusign": "DocuSign",
    "bitbucket": "Bitbucket",
    "stripe": "Stripe",
    "paypal": "PayPal",
    "quickbooks": "QuickBooks",
    "mailchimp": "Mailchimp",
    "sendgrid": "SendGrid",
    "twilio": "Twilio",
    "airtable": "Airtable",
    "notion": "Notion",
    "slack": "Slack",
    "discord": "Discord",
    "telegram": "Telegram",
    "figma": "Figma",
    "linear": "Linear",
    "jira": "Jira",
    "confluence": "Confluence",
    "asana": "Asana",
    "trello": "Trello",
    "shopify": "Shopify",
    "woocommerce": "WooCommerce",
    "zoom": "Zoom",
    "calendly": "Calendly",
    "intercom": "Intercom",
    "datadog": "Datadog",
    "sentry": "Sentry",
    "vercel": "Vercel",
    "cloudflare": "Cloudflare",
    "digitalocean": "DigitalOcean",
    "elevenlabs": "ElevenLabs",
    "perplexityai": "Perplexity AI",
    "serpapi": "SerpApi",
    "firecrawl": "Firecrawl",
    "tavily": "Tavily",
    "exa": "Exa",
    "reddit": "Reddit",
    "twitter": "Twitter",
    "facebook": "Facebook",
    "instagram": "Instagram",
    "pinterest": "Pinterest",
    "spotify": "Spotify",
    "box": "Box",
    "evernote": "Evernote",
    "todoist": "Todoist",
    "monday": "monday.com",
    "wrike": "Wrike",
    "freshdesk": "Freshdesk",
    "freshservice": "Freshservice",
    "pipedrive": "Pipedrive",
    "zohocrm": "Zoho CRM",
    "zoho_crm": "Zoho CRM",
    "gong": "Gong",
    "mixpanel": "Mixpanel",
    "amplitude": "Amplitude",
    "posthog": "PostHog",
    "segment": "Segment",
    "snowflake": "Snowflake",
    "bigquery": "BigQuery",
    "redis": "Redis",
    "elasticsearch": "Elasticsearch",
    "pinecone": "Pinecone",
    "docker": "Docker",
    "kubernetes": "Kubernetes",
    "aws": "AWS",
    "gcp": "GCP",
    "azure": "Azure",
}


def fetch(url: str) -> str:
    result = subprocess.run(
        ["curl", "-fsSL", "--max-time", "60", "-A", "BotSeat-SnapshotGenerator/1.0", url],
        check=True,
        capture_output=True,
    )
    return result.stdout.decode("utf-8", "replace")


def prettify(slug: str) -> str:
    known = DISPLAY_NAMES.get(slug.lower())
    if known:
        return known
    words = [w for w in re.split(r"[_\-\s]+", slug) if w]
    return " ".join(w[:1].upper() + w[1:] for w in words)


def slugs_from_sitemap(url: str, marker: str) -> list[str]:
    xml = fetch(url)
    found = set()
    for loc in re.findall(r"<loc>\s*([^<\s]+)\s*</loc>", xml):
        if marker not in loc:
            continue
        slug = loc.split(marker, 1)[1].strip("/").split("/")[0]
        slug = slug.lstrip("-_")
        # Skip empty and obviously non-app entries (index pages, numeric ids).
        if len(slug) < 2 or not re.match(r"^[A-Za-z0-9][A-Za-z0-9_\-.]*$", slug):
            continue
        found.add(slug)
    return sorted(found)


def main() -> int:
    # Site URLs hyphenate the slug while Pipedream's Connect API `app` parameter (`name_slug`)
    # uses underscores, e.g. `/apps/google-sheets` -> `google_sheets`.
    pipedream = sorted(
        {slug.replace("-", "_") for slug in slugs_from_sitemap(PIPEDREAM_SITEMAP, "/apps/")}
        | set(PIPEDREAM_EXTRA_SLUGS)
    )
    composio = slugs_from_sitemap(COMPOSIO_SITEMAP, "/toolkits/")
    if len(pipedream) < 500 or len(composio) < 500:
        print(
            f"refusing to write a suspiciously small snapshot (pipedream={len(pipedream)}, composio={len(composio)})",
            file=sys.stderr,
        )
        return 1
    snapshot = {
        "generatedAt": datetime.date.today().isoformat(),
        "pipedream": [[slug, prettify(slug)] for slug in pipedream],
        "composio": [[slug, prettify(slug)] for slug in composio],
    }
    OUTPUT.write_text(json.dumps(snapshot, ensure_ascii=False, separators=(",", ":")) + "\n", encoding="utf-8")
    print(f"wrote {OUTPUT} (pipedream={len(pipedream)}, composio={len(composio)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
