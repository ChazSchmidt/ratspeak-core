#!/usr/bin/env bash
# Checks an App Store provisioning profile for one of Ratspeak Core's iOS
# targets and prints its UUID: the team, the bundle ID, the packet tunnel, the
# App Group, (--multicast, the tunnel's) local network multicast and
# (--time-sensitive, the app's) time-sensitive alerts.
#   assert-ios-signing-profile.sh PROFILE TEAM_ID BUNDLE_ID APP_GROUP [--multicast] [--time-sensitive]
set -euo pipefail

profile="${1:-}"
expected_team_id="${2:-}"
expected_bundle_id="${3:-}"
expected_group="${4:-}"
require_multicast=""
require_time_sensitive=""
for option in "${@:5}"; do
  case "$option" in
    --multicast) require_multicast=1 ;;
    --time-sensitive) require_time_sensitive=1 ;;
    *) echo "unknown option: $option" >&2; exit 2 ;;
  esac
done

if [[ ! -f "$profile" ]]; then
  echo "Provisioning profile is missing: ${profile:-<not supplied>}" >&2
  exit 1
fi
if [[ -z "$expected_team_id" || -z "$expected_bundle_id" || -z "$expected_group" ]]; then
  echo "usage: assert-ios-signing-profile.sh PROFILE TEAM_ID BUNDLE_ID APP_GROUP [--multicast] [--time-sensitive]" >&2
  exit 2
fi

decoded_profile="$(mktemp "${TMPDIR:-/tmp}/ratspeak-core-profile.XXXXXX")"
trap 'rm -f "$decoded_profile"' EXIT

if ! security cms -D -i "$profile" -o "$decoded_profile"; then
  echo "Could not decode provisioning profile: $profile" >&2
  exit 1
fi
plutil -lint "$decoded_profile" >/dev/null

plist_raw() {
  plutil -extract "$2" raw -o - "$1" 2>/dev/null
}

includes() {
  local list
  list="$(plutil -extract "$1" json -o - "$decoded_profile" 2>/dev/null || true)"
  python3 -c 'import json, sys; sys.exit(0 if sys.argv[2] in json.loads(sys.argv[1] or "[]") else 1)' "$list" "$2"
}

uuid="$(plist_raw "$decoded_profile" UUID || true)"
profile_team="$(plist_raw "$decoded_profile" TeamIdentifier.0 || true)"
application_identifier="$(plist_raw "$decoded_profile" Entitlements.application-identifier || true)"
entitlement_team="$(plist_raw "$decoded_profile" 'Entitlements.com\.apple\.developer\.team-identifier' || true)"
debuggable="$(plist_raw "$decoded_profile" Entitlements.get-task-allow || true)"
expires="$(plist_raw "$decoded_profile" ExpirationDate || true)"

if [[ ! "$uuid" =~ ^[A-Fa-f0-9-]+$ ]]; then
  echo "Provisioning profile has no valid UUID" >&2
  exit 1
fi
if [[ "$profile_team" != "$expected_team_id" || "$entitlement_team" != "$expected_team_id" ]]; then
  echo "Provisioning profile team does not match APPLE_TEAM_ID" >&2
  exit 1
fi
if [[ "$application_identifier" != "$expected_team_id.$expected_bundle_id" ]]; then
  echo "Provisioning profile targets $application_identifier, expected $expected_team_id.$expected_bundle_id" >&2
  exit 1
fi
if [[ "$debuggable" != "false" ]]; then
  echo "Provisioning profile is not an App Store distribution profile (get-task-allow=$debuggable)" >&2
  exit 1
fi
if [[ "$(plist_raw "$decoded_profile" ProvisionsAllDevices || true)" == "true" ]]; then
  echo "Provisioning profile is an enterprise profile, not an App Store profile" >&2
  exit 1
fi
if plutil -extract ProvisionedDevices json -o - "$decoded_profile" >/dev/null 2>&1; then
  echo "Provisioning profile is device-scoped, not an App Store profile" >&2
  exit 1
fi
if ! includes 'Entitlements.com\.apple\.developer\.networking\.networkextension' packet-tunnel-provider; then
  echo "Provisioning profile does not allow the packet tunnel (Network Extension)" >&2
  exit 1
fi
if ! includes 'Entitlements.com\.apple\.security\.application-groups' "$expected_group"; then
  echo "Provisioning profile does not include the App Group $expected_group" >&2
  exit 1
fi
if [[ -n "$require_multicast" && \
  "$(plist_raw "$decoded_profile" 'Entitlements.com\.apple\.developer\.networking\.multicast' || true)" != "true" ]]; then
  echo "Provisioning profile does not include com.apple.developer.networking.multicast=true" >&2
  exit 1
fi
if [[ -n "$require_time_sensitive" && \
  "$(plist_raw "$decoded_profile" 'Entitlements.com\.apple\.developer\.usernotifications\.time-sensitive' || true)" != "true" ]]; then
  echo "Provisioning profile does not include com.apple.developer.usernotifications.time-sensitive=true" >&2
  exit 1
fi

if [[ -z "$expires" ]]; then
  echo "Provisioning profile has no expiration date" >&2
  exit 1
fi
expiration_epoch="$(date -j -f '%Y-%m-%d %H:%M:%S %z' "$expires" '+%s' 2>/dev/null || true)"
if [[ -z "$expiration_epoch" ]]; then
  expiration_epoch="$(date -j -f '%Y-%m-%dT%H:%M:%SZ' "$expires" '+%s' 2>/dev/null || true)"
fi
if [[ -z "$expiration_epoch" || "$expiration_epoch" -le "$(date '+%s')" ]]; then
  echo "Provisioning profile is expired or has an unreadable expiration date: $expires" >&2
  exit 1
fi

printf '%s\n' "$uuid"
