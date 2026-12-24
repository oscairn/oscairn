# The repository's keys

Two Ed25519 keys stand behind the repository. Devices know the repository by its **root key** and
trust nothing that does not lead back to it:

```
root key (offline)  --signs-->  index key (a GitHub secret)  --signs-->  repository.json, on every publish
```

- **The root key** signs only index keys. It is made on a machine with no network and never touches
  one that has one. Its public half is built into Oscairn.
- **The index key** signs `repository.json` on each publish. GitHub Actions holds it, so it is the one
  to expect to lose, and it can be replaced without devices noticing.

There is no way to replace the root key that devices follow on their own
([below](#the-root-key-is-lost-or-stolen)). That is why making it is a ceremony.

## The root key ceremony

Do it once. You need a computer that will not go online again until it is erased (a laptop started
from a live USB with its network off will do), `oscairn-sign` built for it from a commit you
reviewed, and three new USB sticks: two for the root key and one, **the courier**, for what is public. A
second person as witness is better than none.

1. Start the machine with no network: cable out, Wi-Fi and Bluetooth off. Check that it has none. Put `oscairn-sign` on it from
   the courier and compare its SHA-256 with the one you noted where you built it.
2. Make both keys:

   ```sh
   umask 077
   oscairn-sign key root.key          # prints: key <ID> <public key>
   oscairn-sign key index.key
   ```

   Write both IDs and public keys on paper.
3. Sign the index key with the root key, and check it:

   ```sh
   printf '%s\n' <index public key> > index-key.pub      # 64 hex digits and one newline
   oscairn-sign file root.key index-key.pub index-key.sig
   oscairn-sign verify-file index-key.pub index-key.sig  # must print the root key's ID and public key
   ```

4. Copy `root.key` to each of the two root sticks, each encrypted (LUKS, or an encrypted disk image)
   with a passphrase that is written down and kept apart from the stick. `root.key` is 79 bytes of
   text, so a printed copy in a sealed envelope is a good third.
5. **Prove each copy**, from the stick after unplugging it and opening it again. Signatures are deterministic, so a good
   copy makes the same file:

   ```sh
   oscairn-sign file /media/stick/root.key index-key.pub again.sig && cmp again.sig index-key.sig
   ```

6. Put on the courier: `index-key.pub`, `index-key.sig` and `index.key`. **Never `root.key`.**
7. Erase the machine, or destroy the live session by powering it off.
8. Store the two root sticks in two buildings. Note, not in this repository, where they are and who can
   reach them, and the passphrases elsewhere.
9. On an online machine, put the root public key in `repository-config.json` as `rootKey`, and the index
   public key with the signature from `index-key.sig` as `indexKey`. Put the whole of `index.key` in the
   `OSCAIRN_INDEX_KEY` Actions secret, then erase the courier.
10. Publish. The job stops if the secret is not the key the configuration names. Compare the live
    `repository.json`'s `rootKey` with the paper.
11. Record in the pull request: the date, who was there, both public keys, the commit `oscairn-sign` was
    built from, and that each copy was proved.

Once a year, prove each root stick again as in step 5, on an offline machine.

## Replacing the index key

At once when it may have been seen by anyone, and whenever someone who could read the secret leaves.

1. On an offline machine, with a root stick: make a new `index.key`, sign it and check it (steps 2 and
   3 above, without making a root key).
2. In **one** pull request, put the new key and signature in `repository-config.json`'s `indexKey`, and
   the **old** public key in `revoked.json`'s `keys`, with a reason and date. The checks refuse one
   without the other.
3. Replace the `OSCAIRN_INDEX_KEY` secret, then merge. (In the other order the publish in between fails,
   and nothing is published.)
4. Bring the mirrors up to date.

The old key stays in `revoked.json` for good. A device that has read the new list remembers it, and
refuses the old key whatever a later root says; the checks refuse a list that forgets one.

### If it was stolen

The thief can sign a root that any device accepts until that device reads the new list. Signing is all: a
plugin still needs its publisher's signature, and a publisher's code still needs the user's yes the
first time. What to look for and undo:

- **A higher serial.** A device refuses a serial lower than one it has seen, so if the thief published
  serial 100000, devices that saw it ignore this repository until it passes that. The serial is the number of commits on `main`;
  add an offset to `--serial` in `publish.yml` that puts it above the thief's, and keep it.
  Against the largest number there is, nothing in the repository helps: those devices need their kept serial removed
  (`repositories.json` in the data folder), or a new root key.
- **A list that revokes the new index key.** A device that kept it refuses the new key. Make another
  index key and publish with that.
- **Withdrawals that are not ours.** They go when the device reads the next good root.

## The root key is lost or stolen

**Lost** (every copy): the repository goes on publishing with the present index key, which can then never
be replaced. Plan a new root key at once.

**Stolen:** the thief can be the repository, to every device, whatever the list says.

Either way the only way on is a new root key, which is a new repository to every device:

1. Hold the ceremony again.
2. Change the key built into Oscairn: `official` in `core/control/src/packages.cpp` and in
   `core/control/rust/src/files/packages.rs`, `core/package/rust/src/signing.rs`, and
   `OFFICIAL_KEY` in `tools/preinstall-fetch.py` (search for the old key's first digits: tests, `live-check.py` and documents name it too).
   Release that, and a system image for every device.
3. Until a device is updated it refuses the new root at the repository's address, naming both keys, and
   keeps what it has installed. Say so where users look.
