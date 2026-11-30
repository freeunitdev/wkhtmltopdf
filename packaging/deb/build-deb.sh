#!/bin/sh
# Make a .deb package from the wkhtmltopdf and wkhtmltoimage binaries.
#
#   packaging/deb/build-deb.sh SUFFIX WKHTMLTOPDF WKHTMLTOIMAGE OUTDIR
#
# SUFFIX is the distribution part of the file name, for example debian13
# or ubuntu24.04. The script needs dpkg-dev: dpkg-shlibdeps calculates the
# Depends field from the libraries that the binaries use.
set -eu

if [ $# -ne 4 ]; then
    echo "usage: $0 SUFFIX WKHTMLTOPDF WKHTMLTOIMAGE OUTDIR" >&2
    exit 2
fi
suffix=$1
pdf=$2
image=$3
out=$4

root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(tr -d '[:space:]' < "$root/VERSION")
arch=$(dpkg --print-architecture)
name=wkhtmltopdf_${version}_${suffix}_${arch}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# dpkg-shlibdeps reads debian/control. It finds the package root by DEBIAN/.
pkg=$work/debian/wkhtmltopdf

install -Dm755 "$pdf" "$pkg/usr/bin/wkhtmltopdf"
install -Dm755 "$image" "$pkg/usr/bin/wkhtmltoimage"
install -Dm644 "$root/LICENSE" "$pkg/usr/share/doc/wkhtmltopdf/copyright"
mkdir "$pkg/DEBIAN"

printf 'Source: wkhtmltopdf\n\nPackage: wkhtmltopdf\nArchitecture: any\n' \
    > "$work/debian/control"
shlibs=$(cd "$work" && dpkg-shlibdeps -O \
    debian/wkhtmltopdf/usr/bin/wkhtmltopdf debian/wkhtmltopdf/usr/bin/wkhtmltoimage)
depends=${shlibs#shlibs:Depends=}
if [ -z "$depends" ] || [ "$depends" = "$shlibs" ]; then
    echo "$0: dpkg-shlibdeps gave no Depends: $shlibs" >&2
    exit 1
fi

cat > "$pkg/DEBIAN/control" <<CONTROL
Package: wkhtmltopdf
Version: ${version}
Architecture: ${arch}
Maintainer: wkhtmltopdf contributors
Installed-Size: $(du -sk "$pkg/usr" | cut -f1)
Depends: ${depends}
Recommends: chromium | chromium-browser
Section: utils
Priority: optional
Homepage: https://github.com/freeunitdev/wkhtmltopdf
Description: Command-line tool to render HTML into PDF and various image formats
CONTROL

mkdir -p "$out"
dpkg-deb --root-owner-group --build "$pkg" "$out/$name.deb"
