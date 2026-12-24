# Repository policy

What the official Oscairn package repository accepts, when something is taken down, who decides,
and what that does on people's instruments. The format and the mechanics are in the
[README](README.md) and [RFC 0031](https://github.com/oscairn/oscairn/blob/main/docs/rfcs/0031-package-repository-and-distribution.md#takedown-and-revocation);
the keys are in [KEYS.md](KEYS.md).

## What is accepted

- A package whose publisher signed it, whose license lets the repository and its mirrors
  distribute it, and which passes the checks. A plugin under the GPL, LGPL or AGPL names its source.
- A maintainer reviews a publisher's first submission and any package that newly brings plugin or
  app code. Being listed is not an endorsement or an audit: devices still ask their user before
  they first run a publisher's code.
- A published version never changes and is never quietly removed. A publisher who regrets one
  publishes a fix and **yanks** it: it is no longer offered, and Performances that use it still get it.
- Refused: malware; code that harms a device or its data on purpose; content the
  publisher has no right to distribute; a package that passes itself off as another's.

## Takedown

A takedown is the maintainers' decision, against the publisher's wish if need be. It uses the
narrowest of these that stops the harm:

| What | Entry in `revoked.json` | When |
| --- | --- | --- |
| One platform's build | `builds` | That build is harmful or infected, and the others are not |
| A version | `versions` | The release is harmful, or may not be distributed |
| A publisher's key | `keys` | The key was stolen or published, or its holder publishes malware: everything it signed is withdrawn |

**For safety** (malware, a build that destroys data or damages a device): the maintainers act first
and ask afterwards. The official repository's `builds` and `keys` entries apply on a device to
every other repository's packages too, so they are for safety alone.

**For rights** (a copyright, trademark or license claim): the version is withdrawn with `versions`,
never with `keys` or `builds`, so nothing reaches beyond this repository. The publisher is asked
first, unless the claim is plainly right or the law sets a deadline. Copies already installed are a
matter between the parties.

A package that is only broken, outdated, abandoned or unpopular is not taken down.

### What it does

- The version is never offered or installed again from this repository, even when a Performance names it.
- A copy already installed is **reported to its user, with the reason, and never removed or
  disabled**. Nothing interrupts a performance. The user decides.
- The withdrawn files, and the ready-made archives made from them, are deleted from the releases by
  the publish that adds the entry. Files another version still uses stay.
- A device learns of it when it next reads the repository, or when its system is updated: system
  images carry the list. One that does neither does not learn of it.

### Reporting a package

- **For safety:** report it privately with "Report a vulnerability" under this repository's
  Security tab. Give the package, version and platform, what it does and how you know.
- **For rights:** open an issue naming the package, the version, the work and where the original is,
  and your standing to ask, or use GitHub's own
  [copyright process](https://docs.github.com/en/site-policy/content-removal-policies/dmca-takedown-policy),
  which goes to GitHub.
- Anything else goes to the publisher first.

### Who decides

The maintainers named in [`CODEOWNERS`](.github/CODEOWNERS); one is enough. A maintainer does not
decide on a package they publish or a claim they are party to when another can.

Every takedown is a commit to `revoked.json` by pull request, with its reason (which users see) and
date, so the record is public. A detail that would help an attacker is left out until it is safe to
add, and the entry says that it was.

### Appeal

The publisher is told in the pull request or issue that proposed it. To appeal, comment there or open
an issue: say what is wrong with the decision, or what changed. A maintainer who did not decide it
answers when there is one, else the one who did, in public and with a reason.

A `versions` or `builds` entry, or a publisher's key in `keys`, that was wrong is removed by another
pull request; devices drop it when they next read the repository, and the files are published again.
A stolen key is never taken off the list. An old **index** key can never be: the checks refuse it.

## Carrying out a takedown

1. Open a pull request that adds the entry, and merge it. For safety this comes before anything else.
   Publishing deletes the files.
2. For rights, when the archive itself is committed here (`packages/<id>/<version>.olib`), delete it in
   a **second** pull request, after the first has published: the first needs it to know which files
   to delete. Keep the version's `.json`. The version then leaves the index; devices still report
   it by the list. If the archive went first, publishing warns, and its files are deleted by hand.
   It remains in Git's history; ask GitHub to purge it when the claim requires that.
3. Run the mirrors' update, or tell who runs them (below).
4. Check that a device reports it, and tell the publisher.

## Mirrors

Anyone may copy the repository; no permission is needed, and devices check every file whoever
serves it. A mirror listed in `repository-config.json` is one devices are sent to, so whoever runs it:

- copies the repository whole and unchanged, with `mirror.py` ([README](README.md#mirrors)), at least
  daily, and within a day of a takedown;
- serves it over `https://` with no login, and logs no more than running the server needs;
- is on another host and another account than the repository itself, or it does not survive that
  host's loss;
- says so when it is going away. A maintainer removes a mirror that is stale or gone.

## Changing this policy

By pull request, reviewed by a maintainer. A change does not apply to takedowns already decided.
