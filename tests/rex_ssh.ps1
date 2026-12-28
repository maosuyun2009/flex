# Run from the project root. Restrict the echo test to sessions created here.
param([Parameter(Mandatory)][string[]]$RexHost)
$ErrorActionPreference = 'Stop'
$oldEndpoint = $env:FLEX_SSH_ENDPOINT
$oldSession = $env:FLEX_SSH_SESSION
$oldEcho = $env:FLEX_SSH_ECHO
try {
    cargo test --locked --release -p flex-engine --test rex_ssh --no-run
    if ($LASTEXITCODE -ne 0) { throw 'Failed to build the SSH test' }
    foreach ($name in $RexHost) {
        if ($name -cnotmatch '\A[a-zA-Z0-9][a-zA-Z0-9_.-]{0,252}\z') { throw 'Use an SSH alias' }
        $flags = @('--autostart=false')
        $label = 'flex-echo-' + [guid]::NewGuid().ToString('N').Substring(0,12)
        $env:FLEX_SSH_ENDPOINT = "ssh://$name"
        $flags += @('-S', $env:FLEX_SSH_ENDPOINT)
        $program = @('sh','-c',('echo ready-'+$label+'; read line; echo "received-$line"; sleep 120'))
        $id = rex @flags new $label -- @program
        if ($LASTEXITCODE -ne 0 -or $id -notmatch '^session:[a-f0-9-]+$') { throw "Failed creating test on $name" }
        try {
            $env:FLEX_SSH_SESSION = $id
            $env:FLEX_SSH_ECHO = $label
            cargo test --locked --release -p flex-engine --test rex_ssh -- --ignored --nocapture
            if ($LASTEXITCODE -ne 0) { throw "Test failed for $name" }
        } finally {
            rex @flags session kill $id
            if ($LASTEXITCODE -ne 0) { Write-Warning "Check $label on $name" }
        }
    }
} finally {
    $env:FLEX_SSH_ENDPOINT = $oldEndpoint
    $env:FLEX_SSH_SESSION = $oldSession
    $env:FLEX_SSH_ECHO = $oldEcho
}
