#!/bin/bash
# Make room on the MacBook2,1's Debian disk for the files of reemplazo, without
# installing it: a partition of 3 MiB at the end of the swap. Run it on Debian,
# as root, with the swap off.
#
#   files-partition.sh [--drivers] <disk>            show what it would do
#   files-partition.sh [--drivers] --apply <disk>    do it
#
# --drivers also makes the partition where drivers are stored, of 64 MiB.
#
# It knows one disk: the size, the partitions and the log region below have to
# be exactly these, or it does nothing. The partition of Debian and the boot
# sector are not touched, and the swap keeps its number, GUID and UUID.
set -euo pipefail

SECTORS=234441648
BIOS_GRUB=21686148-6449-6E6F-744E-656564454649
LINUX=0FC63DAF-8483-4772-8E79-3D69D8477DE4
SWAP=0657FD6D-A4AB-43C4-84E5-0933C84B4F4F
# number, first and last sector, type
BEFORE=(
    "1 2048 4095 $BIOS_GRUB"
    "2 4096 214941695 $LINUX"
    "3 214941696 234440703 $SWAP"
)
# Nothing may be in use from the end of the swap on, except reemplazo's log.
LOG=234440708
LOG_MAGIC=REEMPLAZO-LOG-v1
# filestore::PARTITION_TYPE and driver_wire::store::PARTITION_TYPE
FILES=E4521C7A-960B-4F4D-A358-1EC7602DB934
DRIVERS=5D0C912E-43B7-461A-8C0F-D26739E514A8
FILES_SECTORS=6144
DRIVERS_SECTORS=131072

die() {
    echo "files-partition: $*" >&2
    exit 1
}

apply=no drivers=no disk=
for word in "$@"; do
    case $word in
    --apply) apply=yes ;;
    --drivers) drivers=yes ;;
    -*) die "unknown option $word" ;;
    *)
        [ -z "$disk" ] || die "one disk only"
        disk=$word
        ;;
    esac
done
[ -n "$disk" ] || die "usage: files-partition.sh [--drivers] [--apply] <disk>"
for tool in sgdisk partx mkswap blkid blockdev; do
    command -v $tool >/dev/null || die "$tool is missing (packages gdisk, fdisk and util-linux)"
done
[ -b "$disk" ] || die "$disk is not a disk"
disk=$(readlink -f "$disk")
name=${disk##*/}
case $name in
*[0-9]) part=${disk}p ;;
*) part=$disk ;;
esac

# What sgdisk says about partition $1, as "number first last type".
row() {
    sgdisk -i "$1" "$disk" | awk -v n="$1" '
        /^Partition GUID code:/ { type = $4 }
        /^First sector:/ { first = $3 }
        /^Last sector:/ { last = $3 }
        END { print n, first, last, type }'
}
field() { sgdisk -i "$1" "$disk" | sed -n "s/^$2: //p"; }
table() { sgdisk -p "$disk" | awk 'found { print $1 } /^Number/ { found = 1 }' | xargs; }
sysfs() { cat "/sys/class/block/${part##*/}$1/$2" 2>/dev/null || echo none; }
show() {
    printf '  %-3s %11s %11s %9s  %s\n' nr first last MiB type
    local nr first last type
    while read -r nr first last type; do
        printf '  %-3s %11s %11s %9s  %s\n' "$nr" "$first" "$last" \
            $(((last - first + 1) / 2048)) "$type"
    done
}
bytes() { dd if="$disk" bs=512 skip="$1" count="$2" status=none; }

# The disk and its table.
[ "$(blockdev --getsz "$disk")" = $SECTORS ] || die "$disk has not $SECTORS sectors"
[ "$(blockdev --getss "$disk")" = 512 ] || die "$disk has no sectors of 512 bytes"
sgdisk -v "$disk" | grep -q '^No problems found' || die "sgdisk finds problems in the table"
[ "$(table)" = "1 2 3" ] || die "the partitions are not 1, 2 and 3: $(table)"
for want in "${BEFORE[@]}"; do
    nr=${want%% *}
    got=$(row "$nr")
    [ "$got" = "$want" ] || die "partition $nr is \"$got\", not \"$want\""
    [ "$(sysfs "$nr" start) $(sysfs "$nr" size)" = "$(set -- $want; echo "$2 $(($3 - $2 + 1))")" ] ||
        die "Linux still uses another partition $nr"
done
[ "$(field 3 'Attribute flags')" = 0000000000000000 ] || die "the swap has attributes"
[ "$(bytes $LOG 1 | head -c 16 | tr -d '\0')" = $LOG_MAGIC ] || die "the log region is not there"

# The swap: idle, and a swap.
swap=${part}3
in_use() { awk '{ print $1 }' /proc/swaps | xargs -r readlink -f 2>/dev/null | grep -qx "$swap"; }
! in_use || die "the swap is on: swapoff $swap"
[ -z "$(ls "/sys/class/block/${swap##*/}/holders")" ] || die "something uses $swap"
[ "$(blkid -p -s TYPE -o value "$swap")" = swap ] || die "$swap has no swap, or a suspended system"
uuid=$(blkid -p -s UUID -o value "$swap")
[ -n "$uuid" ] || die "the swap has no UUID"
label=$(blkid -p -s LABEL -o value "$swap" || true)
guid=$(field 3 'Partition unique GUID')
title=$(field 3 'Partition name')
title=${title#\'} title=${title%\'}

# The new table, from the end of the swap backwards.
read -r _ first end _ <<<"${BEFORE[2]}"
files=$((end + 1 - FILES_SECTORS))
swap_end=$((files - 1))
after=("${BEFORE[0]}" "${BEFORE[1]}")
new=(-n "4:$files:$end" -t "4:$FILES" -c "4:reemplazo files")
added=("4 $files $end $FILES")
if [ $drivers = yes ]; then
    stored=$((files - DRIVERS_SECTORS))
    new+=(-n "5:$stored:$swap_end" -t "5:$DRIVERS" -c "5:reemplazo drivers")
    added+=("5 $stored $swap_end $DRIVERS")
    swap_end=$((stored - 1))
fi
after+=("3 $first $swap_end $SWAP" "${added[@]}")

echo "$disk now:"
printf '%s\n' "${BEFORE[@]}" | show
echo "$disk afterwards (swap UUID $uuid and GUID $guid stay):"
printf '%s\n' "${after[@]}" | show
if [ $apply = no ]; then
    echo "Nothing was written. Add --apply to do it."
    exit 0
fi

# From here on it writes. First, everything that it replaces.
backup=${BACKUP_DIR:-/var/backups}/reemplazo-gpt-$(date +%Y%m%d-%H%M%S)
mkdir -p "$backup"
sgdisk --backup="$backup/gpt.bin" "$disk" >/dev/null
bytes 0 1 >"$backup/lba0.bin"
bytes "$first" 8 >"$backup/swap-header.bin"
sync
[ "$(stat -c %s "$backup/lba0.bin")" = 512 ] && [ -s "$backup/gpt.bin" ] || die "no backup in $backup"

cat >"$backup/restore.txt" <<END
swapoff $swap
sgdisk --load-backup=$backup/gpt.bin $disk
dd if=$backup/lba0.bin of=$disk bs=512 count=1 conv=notrunc,fsync
partx --delete --nr 4: $disk
partx --update --nr 3 $disk
mkswap -U $uuid${label:+ -L '$label'} $swap
END
sync
[ -s "$backup/restore.txt" ] || die "no backup in $backup"
echo "To go back by hand, now or later (the files of reemplazo are lost):"
sed 's/^/  /' "$backup/restore.txt"
echo "These lines are also in $backup/restore.txt."

undo() {
    # Nothing stops this, not even a terminal that is gone.
    trap - ERR
    trap '' INT TERM HUP PIPE
    set +e
    echo "files-partition: failed or interrupted; putting the old table back" >&2
    sgdisk --load-backup="$backup/gpt.bin" "$disk" >/dev/null || true
    dd if="$backup/lba0.bin" of="$disk" bs=512 count=1 conv=notrunc,fsync status=none || true
    partx --delete --nr 4: "$disk" 2>/dev/null || true
    partx --update --nr 3 "$disk" || true
    in_use || dd if="$backup/swap-header.bin" of="$disk" bs=512 seek="$first" conv=notrunc,fsync status=none
    if bytes 0 1 | cmp -s - "$backup/lba0.bin" && [ "$(table)" = "1 2 3" ] &&
        [ "$(row 3)" = "${BEFORE[2]}" ]; then
        echo "The old table is back." >&2
    else
        echo "THE OLD TABLE IS NOT BACK. Do what $backup/restore.txt says." >&2
    fi
    exit 1
}
trap undo ERR INT TERM HUP

# One call, so that the table is written once.
sgdisk -d 3 -n "3:$first:$swap_end" -t "3:$SWAP" -u "3:$guid" -c "3:$title" "${new[@]}" "$disk" >/dev/null
# The boot sector has a table of its own for Apple's firmware: as it was.
if ! bytes 0 1 | cmp -s - "$backup/lba0.bin"; then
    dd if="$backup/lba0.bin" of="$disk" bs=512 count=1 conv=notrunc,fsync status=none
fi
sync
# The disk is in use, so Linux takes the changed partitions one by one.
partx --update --nr 3 "$disk"
for want in "${added[@]}"; do
    nr=${want%% *}
    [ "$(sysfs "$nr" size)" != none ] || partx --add --nr "$nr" "$disk"
done
command -v udevadm >/dev/null && udevadm settle || true
for want in "${after[@]}"; do
    read -r nr start last _ <<<"$want"
    [ "$(row "$nr")" = "$want" ]
    # Writing with the old sizes would write on the new partitions.
    [ "$(sysfs "$nr" start) $(sysfs "$nr" size)" = "$start $((last - start + 1))" ]
done
[ "$(field 3 'Partition unique GUID')" = "$guid" ]
[ "$(blockdev --getsz "$swap")" = $((swap_end - first + 1)) ]
bytes 0 1 | cmp -s - "$backup/lba0.bin"
if in_use; then false; fi

for want in "${added[@]}"; do
    read -r nr start last _ <<<"$want"
    dd if=/dev/zero of="$part$nr" bs=512 count=$((last - start + 1)) conv=fsync status=none
done
mkswap -U "$uuid" ${label:+-L "$label"} "$swap" >/dev/null
sync
[ "$(blkid -p -s UUID -o value "$swap")" = "$uuid" ]
trap - ERR INT TERM HUP

echo "Done. The old table is in $backup."
echo "sgdisk now warns about MBR partition 3: the boot sector still has the swap"
echo "with its old size, on purpose. Linux and reemplazo use the GPT."
echo "Turn the swap on again with: swapon $swap"
echo "To go back: $backup/restore.txt, printed above."
