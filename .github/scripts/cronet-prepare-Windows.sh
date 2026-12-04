#!/usr/bin/env bash
set -euo pipefail

pwsh -NoProfile -NonInteractive -Command '
    if (!(Get-Command ninja -ErrorAction SilentlyContinue)) {
        choco install ninja -y
        exit $LASTEXITCODE
    }
'
