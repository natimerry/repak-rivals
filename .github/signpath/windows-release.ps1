param(
    [Parameter(Mandatory)]
    [ValidateSet('Stage', 'Install', 'Finalize')]
    [string]$Phase,
    [Parameter(Mandatory)]
    [string]$Directory
)

$ErrorActionPreference = 'Stop'
$Directory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Directory)
$standaloneSuffix = '-self-contained.zip'
$target = 'x86_64-pc-windows-msvc'
$packages = 'repak-gui', 'retoc-rivals-cli'
$archives = foreach ($package in $packages) {
    [pscustomobject]@{
        Name = "$package-$target.zip"
        Path = "target/distrib/$package-$target.zip"
        Executable = "$package.exe"
    }
    [pscustomobject]@{
        Name = "$package-$target$standaloneSuffix"
        Path = "target/standalone-dist/$package-$target$standaloneSuffix"
        Executable = "$package.exe"
    }
}

function Update-ManifestChecksums($Path, $Hashes) {
    $manifest = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -AsHashtable
    foreach ($archive in $archives) {
        if ($archive.Name.EndsWith($standaloneSuffix)) { continue }

        $artifact = $manifest.artifacts[$archive.Name]
        if ($null -eq $artifact -or $artifact.checksum -cne "$($archive.Name).sha256") {
            throw "Missing checksum metadata for $($archive.Name) in $Path"
        }
        $artifact.checksums ??= @{}
        $artifact.checksums.sha256 = $Hashes[$archive.Name]
    }
    $manifest | ConvertTo-Json -Depth 100 | Set-Content -LiteralPath $Path -Encoding utf8NoBOM
}

if ($Phase -eq 'Stage') {
    New-Item -Path $Directory -ItemType Directory | Out-Null
    foreach ($archive in $archives) {
        Copy-Item -LiteralPath $archive.Path -Destination $Directory
    }

    $metadataJson = cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Could not read Cargo package versions' }
    $metadata = $metadataJson | ConvertFrom-Json
    $versions = @($metadata.packages | Where-Object { $_.name -in $packages } |
        Select-Object -ExpandProperty version)
    if ($versions.Count -ne $packages.Count -or $versions[0] -ne $versions[1]) {
        throw 'The Windows release packages must have the same version'
    }
    "version=$($versions[0])" | Add-Content -LiteralPath $env:GITHUB_OUTPUT -Encoding utf8NoBOM
    return
}

$hashes = [ordered]@{}

if ($Phase -eq 'Install') {
    $verificationDirectory = New-Item -Path (Join-Path $Directory 'verification') -ItemType Directory
    foreach ($archive in $archives) {
        $signedZip = Join-Path $Directory $archive.Name
        $zip = [IO.Compression.ZipFile]::OpenRead($signedZip)
        try {
            $entries = @($zip.Entries | Where-Object { $_.FullName -ceq $archive.Executable })
            if ($entries.Count -ne 1) {
                throw "Expected exactly one root $($archive.Executable) in $($archive.Name)"
            }
            $executable = Join-Path $verificationDirectory.FullName "$($archive.Name).exe"
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0], $executable)
        } finally {
            $zip.Dispose()
        }
        $signature = Get-AuthenticodeSignature -LiteralPath $executable
        if ($signature.Status -ne 'Valid') {
            throw "Invalid Authenticode signature in $($archive.Name): $($signature.StatusMessage)"
        }
        $hashes[$archive.Name] = (Get-FileHash -LiteralPath $signedZip -Algorithm SHA256).Hash.ToLowerInvariant()
    }

    Update-ManifestChecksums 'dist-manifest.json' $hashes
    foreach ($archive in $archives) {
        Copy-Item -LiteralPath (Join-Path $Directory $archive.Name) -Destination $archive.Path -Force
        if ($archive.Name.EndsWith($standaloneSuffix)) { continue }

        "$($hashes[$archive.Name]) *$($archive.Name)`n`n" |
            Set-Content -LiteralPath "$($archive.Path).sha256" -Encoding utf8NoBOM -NoNewline
    }
    return
}

# cargo-dist can omit local hashes when it creates the final manifest and sha256.sum.
foreach ($archive in $archives) {
    $path = Join-Path $Directory $archive.Name
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if (!$archive.Name.EndsWith($standaloneSuffix)) {
        $checksum = Get-Content -LiteralPath "$path.sha256" -Raw
        if ($checksum.Trim() -cne "$hash *$($archive.Name)") {
            throw "Checksum mismatch for $($archive.Name)"
        }
    }
    $hashes[$archive.Name] = $hash
}
Update-ManifestChecksums (Join-Path $Directory 'dist-manifest.json') $hashes

$aggregatePath = Join-Path $Directory 'sha256.sum'
$aggregate = @(Get-Content -LiteralPath $aggregatePath | Where-Object {
    $_ -and !$hashes.Contains(($_ -replace '^\S+ [ *]', ''))
})
$aggregate += foreach ($archive in $archives) { "$($hashes[$archive.Name]) *$($archive.Name)" }
($aggregate -join "`n") + "`n`n" | Set-Content -LiteralPath $aggregatePath -Encoding utf8NoBOM -NoNewline
