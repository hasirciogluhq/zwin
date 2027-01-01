# share.sh in  : packs shared/ into the FAT disk img/shared.dmg that the VM sees.
# share.sh out : copies the out/ folder of that disk back to shared/out.
# zwin runs it with ZWIN_ROOT as the folder of the VM.
set -eu
cd "$ZWIN_ROOT"
disk=img/shared.dmg
mnt=$PWD/run/share
export COPYFILE_DISABLE=1
mkdir -p img shared/out "$mnt"
[ -f shared/shared.txt ] || echo shared > shared/shared.txt
if [ "$1" = in ]; then
  mb=$(($(du -sm shared | cut -f1) + 128))
  rm -f "$disk"
  hdiutil create -quiet -size "${mb}m" -layout MBRSPUD -fs "MS-DOS FAT32" -volname SHARED "$disk"
fi
hdiutil attach -quiet -nobrowse -mountpoint "$mnt" "$disk"
trap 'hdiutil detach -quiet "$mnt" || hdiutil detach -quiet -force "$mnt"' EXIT
if [ "$1" = in ]; then
  cp -RX shared/ "$mnt/"
  cp -RX run/guest "$mnt/zwin"
elif [ -d "$mnt/out" ]; then
  cp -RX "$mnt/out/" shared/out/
fi
