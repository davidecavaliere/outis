# Infrastructure

## The web app on AWS

`web.yml` is a CloudFormation stack, `outis-web`: a private S3 bucket behind
CloudFront, with security headers (a strict Content Security Policy among
them: the page holds the device's keys). The release workflow's `Web` job
deploys the stack and uploads each release with `scripts/publish-web.sh`.

One-time setup:

1. An IAM user for CI, `outis-web-deploy`, with `deploy-policy.json`, and an
   access key for it.
2. In the repository settings, environment `web`: secrets
   `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`; repository variable
   `AWS_REGION` (e.g. `eu-west-2`). The job is skipped until `AWS_REGION` is set.
3. Optional custom domain: an ACM certificate for it in `us-east-1`, then
   variables `WEB_DOMAIN` and `WEB_CERTIFICATE_ARN`, and a CNAME from the
   domain to the distribution (stack output `Url`).

By hand: `aws cloudformation deploy --stack-name outis-web --template-file infra/web.yml`,
then `scripts/publish-web.sh outis-web web/dist/outis/browser`.

## The relays

`deploy/setup.sh <public-ip>` prepares a host once: Docker, the outis user,
`/opt/outis/compose.yaml` and `.env`, and the deploy command. CI's deploy key
goes in `~/.ssh/authorized_keys` with
`command="/usr/local/sbin/outis-deploy",restrict`. Each release, CI builds
the relay image from the release binary and streams it to the host, which
loads it and restarts the container. Repository variable `DEPLOY_HOSTS` lists
the hosts (`user@host`, space-separated); environment `relays` holds
`DEPLOY_SSH_KEY` and `DEPLOY_KNOWN_HOSTS`.
