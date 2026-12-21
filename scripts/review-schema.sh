# shellcheck shell=bash
# Shared schema for pull request review records. Sourced by scripts/review-record.sh and scripts/land.sh so the
# marker format, model list and effort list live in one place.

# Replaced models stay listed, so past records still read.
HUB_REVIEW_MODELS=(
    council
    gpt-6.3-astra
    opus-5.6
    opus-5.5
    sonnet-5.5
    fable-5.2
    gemini-4-neon
    gemini-helium
    gemini-4-hydrogen
    gemini-4-argon
)
HUB_REVIEW_BANNED_MODEL='gpt-6.2-sol'
HUB_REVIEW_EFFORTS=(low medium high xhigh max)
HUB_REVIEW_SHA_RE='[0-9a-f]{40}'
HUB_REVIEW_ACCOUNT_RE='[a-z0-9][a-z0-9-]*'
HUB_REVIEW_ROUND_RE='[1-9][0-9]*'

hub_review_is_banned_model() {
    [ "$1" = "$HUB_REVIEW_BANNED_MODEL" ]
}

hub_review_valid_model() {
    local candidate=$1 m
    for m in "${HUB_REVIEW_MODELS[@]}"; do
        [ "$candidate" = "$m" ] && return 0
    done
    return 1
}

hub_review_valid_effort() {
    local candidate=$1 e
    for e in "${HUB_REVIEW_EFFORTS[@]}"; do
        [ "$candidate" = "$e" ] && return 0
    done
    return 1
}

hub_review_valid_sha() {
    [[ $1 =~ ^${HUB_REVIEW_SHA_RE}$ ]]
}

hub_review_valid_account() {
    [[ $1 =~ ^${HUB_REVIEW_ACCOUNT_RE}$ ]]
}

hub_review_valid_round() {
    [[ $1 =~ ^${HUB_REVIEW_ROUND_RE}$ ]]
}

hub_review_format_marker() { # verdict sha [model account effort round]
    local verdict=$1 sha=$2
    if [ "$verdict" = trivial ]; then
        printf '<!-- hub-review: trivial sha=%s -->' "$sha"
    else
        printf '<!-- hub-review: %s sha=%s model=%s account=%s effort=%s round=%s -->' \
            "$verdict" "$sha" "$3" "$4" "$5" "$6"
    fi
}

# Prints a jq program that extracts valid review records from a GitHub issue comments JSON array.
# Markers inside code fences (``` or ~~~), and comments from anyone but OWNER, MEMBER or COLLABORATOR, don't count.
hub_review_jq_filter() {
    local models='' efforts='' item escaped
    for item in "${HUB_REVIEW_MODELS[@]}"; do
        escaped=${item//./\\\\.}
        models+="${models:+|}$escaped"
    done
    for item in "${HUB_REVIEW_EFFORTS[@]}"; do
        efforts+="${efforts:+|}$item"
    done
    cat <<EOF
    def models: "$models";
    def efforts: "$efforts";
    def full: "^<!-- hub-review: (pass|fail) sha=${HUB_REVIEW_SHA_RE} model=(" + models + ") account=${HUB_REVIEW_ACCOUNT_RE} effort=(" + efforts + ") round=${HUB_REVIEW_ROUND_RE} -->\$";
    def bare: "^<!-- hub-review: trivial sha=${HUB_REVIEW_SHA_RE} -->\$";
    .[]
    | select(.author_association == "OWNER" or .author_association == "MEMBER" or .author_association == "COLLABORATOR")
    | . as \$c
    | reduce ((.body // "") | split("\\n")[] | sub("\\r\$"; "")) as \$line ({fence: false, found: []};
        if (\$line | test("^ {0,3}(\`\`\`|~~~)")) then .fence = (.fence | not)
        elif .fence then .
        elif (\$line | test(full)) or (\$line | test(bare)) then .found += [\$line]
        else . end)
    | .found[]
    | [\$c.created_at, (\$c.id | tostring), (capture("hub-review: (?<v>[a-z]+) sha=(?<s>${HUB_REVIEW_SHA_RE})") | .v, .s)]
    | join("\\u001f")
EOF
}
