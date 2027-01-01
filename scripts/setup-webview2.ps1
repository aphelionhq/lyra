# Blood 0.0.30 requires archive URLs ending in .zip or .tar.gz and an include/ + lib/
# layout. Microsoft's NuGet uses .nupkg and build/native/; stage only the pinned SDK.
$ErrorActionPreference = 'Stop'
$version = '1.0.3537.50'
$sha256 = '5ea526bbd728adda0da4d31219267e96460494a427e4894c4e09d9f320f4b9aa'
$root = Join-Path $PSScriptRoot '../native/webview2'
$tmp = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
New-Item -ItemType Directory $tmp | Out-Null
try {
    $zip = Join-Path $tmp 'webview2.zip'
    Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/microsoft.web.webview2/$version/microsoft.web.webview2.$version.nupkg" -OutFile $zip
    if ((Get-FileHash $zip -Algorithm SHA256).Hash -ine $sha256) { throw 'WebView2 SDK checksum mismatch' }
    Expand-Archive $zip (Join-Path $tmp 'sdk')
    New-Item -ItemType Directory -Force "$root/include", "$root/lib" | Out-Null
    @('*', '!.gitignore') | Set-Content -Path "$root/.gitignore" -Encoding ascii
    Copy-Item "$tmp/sdk/build/native/include/*" "$root/include/"
    Copy-Item "$tmp/sdk/build/native/x64/WebView2LoaderStatic.lib" "$root/lib/"
    Copy-Item "$tmp/sdk/LICENSE.txt" "$root/LICENSE.txt"
} finally { Remove-Item -LiteralPath $tmp -Recurse -Force }
