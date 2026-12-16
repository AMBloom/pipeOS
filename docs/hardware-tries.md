# Trying it on an M920q

What the virtual machine cannot show is tried by hand on a real box
(#404). Each try is short, uses one box and one or two USB sticks, and
writes nothing to the box's internal drive. Results go into
`docs/boot-and-update.md` section 10.

## The first try: does a box start from the stick, and can GRUB save its file

About 25 minutes. You need one M920q with a monitor and keyboard, a USB
stick of 8 GB or more that may be erased, and for step 5 a second stick.

### Make the sticks' contents (on the workstation, about two minutes)

```sh
cd ~/pipeOS && git checkout next && git pull
export TMPDIR=$PWD/target/tmp
scripts/build-trial target/trial
image=target/trial/pipeos-$(cat target/trial/VERSION).squashfs
scripts/make-broken-image $image target/trial/broken.squashfs
scripts/make-broken-image --frozen $image target/trial/frozen.squashfs
scripts/make-stick --other $image --try b $image target/trial/try-healthy.stick
scripts/make-stick --other target/trial/broken.squashfs --try b $image target/trial/try-broken.stick
scripts/make-stick --other target/trial/frozen.squashfs --try b $image target/trial/try-frozen.stick
```

Each `make-stick` prints the stick's ID. The files are 6 GB long and mostly
empty.

### Write one to the USB stick

Plug the stick in and find its name. **Check the size and model: this
erases it.**

```sh
lsblk -o NAME,SIZE,MODEL,TRAN
sudo dd if=target/trial/try-healthy.stick of=/dev/sdX bs=4M conv=sparse status=progress && sync
```

### What to do, and what to write down

1. **Does it start.** Stick in the M920q, power on (F12 for the boot menu
   if it starts its own drive). Expect on the screen, in order:
   `pipeos-grub: disk <ID> slot b`, kernel messages,
   `pipeos-startup: disk <ID> slot b (/dev/sdX3) version ...`, then
   `OpenRC ... is starting up`, then a login prompt. There is no login yet.
   Write down: did it start; which lines appeared; anything in red.
2. **Can GRUB save its file.** That start was slot b, tried once. Hold the
   power button to switch off, then power on. Expect `slot a` this time. If
   it says `slot b` again, the firmware did not let GRUB write to the
   stick: that is the finding (section 10's fallback applies).
3. **Does a panic restart the box.** Write `try-broken.stick` to the stick
   (same `dd` line) and start the box. Expect `slot b`, then
   `Kernel panic`, then about ten seconds, then the box restarts by itself
   and comes up on `slot a`. Write down: did it restart by itself, and how
   long it took.
   **Does a freeze restart the box.** The same with `try-frozen.stick`.
   Expect `slot b`, a line `pipeos-startup: watchdog: <name>, active, 40
   seconds`, and then nothing more to happen until, about 40 seconds later,
   the box restarts by itself and comes up on `slot a`. Write down the
   watchdog's name, and whether it restarted. If the line says `this machine
   has none`, that is the finding (#529).
4. **Firmware settings**, while you are there (F1 at power on): Secure Boot
   on or off; "After Power Loss"; whether a "boot once" choice exists; the
   firmware version; Security Chip (TPM) on, and which kind.
5. **Two sticks.** With the stick from step 3 still in, plug a stick of
   today's version (or any second bootable stick) into another port and
   power on. Write down which one the firmware starts, then swap the two
   ports and try again.

### If nothing appears on the screen

GRUB and the kernel use the firmware's own display. A black screen after
the Lenovo logo means GRUB did not start: check that the stick is first in
the F12 menu and that "UEFI" boot is enabled, and write down what the F12
menu calls the stick.
