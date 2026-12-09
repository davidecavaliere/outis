#!/usr/bin/env bash
# Uploads a web build to the bucket of CloudFormation stack $1 and refreshes
# CloudFront. Usage: scripts/publish-web.sh <stack> <dist-dir>
#
# Angular names every script and stylesheet by its hash: those are cached for
# a year. Everything else (index.html, the service worker and its manifest,
# the WebAssembly engine, icons) is revalidated on every load, so a release
# shows up at once.
set -euo pipefail
stack=${1:?usage: publish-web.sh <stack> <dist-dir>}
dist=${2:?usage: publish-web.sh <stack> <dist-dir>}

output() {
  aws cloudformation describe-stacks --stack-name "$stack" \
    --query "Stacks[0].Outputs[?OutputKey=='$1'].OutputValue" --output text
}
bucket=$(output BucketName)
distribution=$(output DistributionId)

# Named by prefix, not by a dash: ngsw-worker.js and safety-worker.js have one
# too, and they must never be cached.
hashed=(--include 'main-*.js' --include 'chunk-*.js' --include 'polyfills-*.js' --include 'styles-*.css')
aws s3 sync "$dist" "s3://$bucket" --delete --only-show-errors \
  --exclude '*' "${hashed[@]}" \
  --cache-control 'public,max-age=31536000,immutable'
aws s3 sync "$dist" "s3://$bucket" --delete --only-show-errors \
  --exclude 'main-*.js' --exclude 'chunk-*.js' --exclude 'polyfills-*.js' --exclude 'styles-*.css' --exclude 'wasm/*' \
  --cache-control 'public,max-age=0,must-revalidate'
aws s3 cp "$dist/wasm/outis_bg.wasm" "s3://$bucket/wasm/outis_bg.wasm" --only-show-errors \
  --content-type application/wasm --cache-control 'public,max-age=0,must-revalidate'

aws cloudfront create-invalidation --distribution-id "$distribution" --paths '/*' \
  --query 'Invalidation.Id' --output text >/dev/null
echo "published to $(output Url)"
