#!/bin/sh
# Play an outside sender: deliver a message to a PoPosta inbox over SMTP.
#
#   ./send-test-mail.sh                                  # default test mail to hello@
#   ./send-test-mail.sh support@studionorth.test "Printer is on fire" "It really is."
#   FROM="Maya Patel <maya.patel@example.com>" ./send-test-mail.sh hello+invoices@studionorth.test "Invoice" "See attached."
#   IN_REPLY_TO="<message-id@host>" ./send-test-mail.sh ...   # make it a reply in an existing thread
#
# Needs only curl. SMTP_HOST defaults to the dev VM.
set -e
TO="${1:-hello@studionorth.test}"
SUBJECT="${2:-Test message $(date '+%H:%M:%S')}"
BODY="${3:-Hello from the outside world. This message came in over SMTP port 25.}"
FROM="${FROM:-Test Sender <tester@example.com>}"
SMTP_HOST="${SMTP_HOST:-poposta.netbird.local}"
FROM_ADDR=$(printf '%s' "$FROM" | sed -n 's/.*<\(.*\)>.*/\1/p')
[ -n "$FROM_ADDR" ] || FROM_ADDR="$FROM"

MSG=$(mktemp)
trap 'rm -f "$MSG"' EXIT
{
  printf 'From: %s\r\n' "$FROM"
  printf 'To: %s\r\n' "$TO"
  printf 'Subject: %s\r\n' "$SUBJECT"
  printf 'Date: %s\r\n' "$(LC_ALL=C date -R 2>/dev/null || LC_ALL=C date '+%a, %d %b %Y %H:%M:%S %z')"
  printf 'Message-ID: <%s.%s@example.com>\r\n' "$(date +%s)" "$$"
  if [ -n "$IN_REPLY_TO" ]; then
    printf 'In-Reply-To: %s\r\nReferences: %s\r\n' "$IN_REPLY_TO" "$IN_REPLY_TO"
  fi
  printf 'MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n'
  printf '%s\r\n' "$BODY"
} > "$MSG"

curl -sS --url "smtp://$SMTP_HOST:25" --mail-from "$FROM_ADDR" --mail-rcpt "$TO" --upload-file "$MSG"
echo "Delivered \"$SUBJECT\" to $TO"
