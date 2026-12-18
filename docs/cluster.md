# What a cluster is

Status: **draft for review** (issue #400, with #428, #430, #359). Built so
far: sections 3, 4 and 7, the one click of section 5, and from section 6 the
member list, the version, the health verdict and the count. The rules are in
`crates/cluster`, the keys and the list are kept by `pipeosd`
(`membership.rs`), and what goes over the network is in
`crates/pipeos/src/boxes`. `scripts/check-cluster` runs four boxes.

## 1. In one paragraph

Several pipeOS boxes on one network that an Owner has joined together are a
cluster. Every box in it is equal: none is in charge. The boxes share two
things: the list of members, and the authority that signs for the name
`pipeos.local` (section 8). Each box keeps its own users, jobs, secrets,
settings and files. One address, `pipeos.local`, is answered by one box at a
time, and by another when that box goes down. A box by itself is a cluster of
one and runs the same code; nothing on its pages mentions clusters.

## 2. What is shared and what is not

| | Shared by every member | Stays on its own box |
|---|---|---|
| The member list | yes | |
| The cluster authority for `pipeos.local` | yes; its key is kept in each member's vault | |
| Users and passwords | | yes, unless an Owner copies an account (#430) |
| Jobs, schedules, results, the review queue | | yes |
| Secrets | | yes, unless an Owner shares one with chosen boxes, as today |
| Settings, add-ons, the assistant sign-in, pipe | | yes |
| Files and the storage share | | yes; other boxes can see an index (#220) |
| Backups | | yes; another box may be the place a backup is kept (#433) |

A box that dies takes its jobs and files with it. The cluster keeps the
address alive; backup keeps the work alive (#433).

## 3. Identity and trust

- Each box has two keys of its own, Ed25519 and ML-DSA-87, made the first
  time it starts. They are the box's identity in a cluster. Its id is worked
  out from both, so it cannot be claimed by another box.
- Boxes talk over TLS 1.3, and each end proves that it has both keys. They
  are plain keys and not certificates: the member list says which keys belong
  to the cluster, nothing in them runs out, and a box whose clock is wrong
  can still join.
- **A box is never a person.** A box's keys let it ask another box
  for the things in section 6 and nothing else. It is never treated as an
  Owner session. The current version treats a member's certificate as a
  signed-in administrator; that is not carried (#391).

## 4. The member list

One record per box:

| Field | Meaning |
|---|---|
| id | the box's permanent id |
| name | the name its Owner gave it |
| authority | the fingerprints of the box's two keys |
| joined | the box's place in the join order: 1 for the box the cluster started on, then 2, 3, … |
| removed | set when an Owner removes the box; the record is kept so the removal cannot be undone by an old copy of the list |

Rules:

- Only an Owner, signed in on a member, changes the list: add, remove, rename.
- A change is sent at once to every member that is up. A member that was down
  takes the list from any member when it comes back.
- Two copies of the list are merged record by record. A record
  present in either copy is kept; "removed" wins over "not removed"; the
  place in the join order never changes once given. If two boxes are added at
  the same moment on two halves of a split network and get the same place,
  the lower id goes first. No box's copy is the master.
- No box can say of itself that it joined again: only the member that let it
  in can. The other members hear of a removal before the removed box does.
  If that member stops before a third box has heard from anybody, the third
  refuses the one that came back until it has heard from a member that knows.
- A list holds 64 records, with those of removed boxes, and takes in no more.
  Nothing clears them yet.
- A box that finds itself marked removed becomes a cluster of one, keeps its
  own data, and tells its Owner.
- A box that stops answering stays in the list, shown as not answering, until
  it returns or an Owner removes it. Nothing expires by itself.

## 5. Joining and leaving

Three ways in. In none of them does a password cross between boxes (#359).

1. **Installed by a member** (#431). The Owner opens "add a machine" on a
   member; the member installs the blank machine and hands it a membership
   made for it during the install. The new box arrives joined.
2. **A new box that nobody has claimed** (#359). It appears by itself on the
   page of every member, and an Owner accepts all that wait with one click.
   The page and the new box's own screen show the same six digits. Comparing
   them is optional, and the page says what is risked without it: somebody on
   the network could pass another machine off as the new box.
3. **A box already in use** (not built). It shows a short code, which an
   Owner types on a member. Until this is built such a box is not offered.

The six digits come from the connection, both boxes' keys and a number from
each box. The accepting box promises its number before it sees the other, so
a machine between the two has one chance in a million of the same digits on
both, each time it tries. So each box begins at most 32 times in the ten
minutes that digits last, and four times with one address. Somebody with one
address has a few chances in 100,000; somebody with dozens of addresses on
the network, about one in a thousand. They can also use the tries up, and so
keep a new box from being accepted while they stay. The click goes to exactly the keys the digits were shown for, and the
new box takes a membership only from a box it worked out digits with.

A box that nobody has claimed joins whichever cluster accepts it first, as its
setup page is open to whoever opens it first. Nothing is on it yet. An Owner
whose new box does not appear, or shows another cluster, starts it again from
its stick.

A box that joined has no accounts. It shows which cluster it is in, and
nobody can claim it: whoever could would be an Owner of a member.

Leaving: an Owner removes a box from any member. The others stop accepting
its keys at once, and it goes back to being by itself when it next hears them. Accounts and secrets that were copied to it from
other boxes are listed for the Owner, since a box that has been taken away
still holds them (#430).

## 6. What one box may ask another

Read only, and only these:

- its health verdict, version and whether an update is under way;
- for the cluster page (#429): its jobs and next runs, what is waiting for
  review, its notices;
- for the file index (#220): the names and sizes of its files, never their
  contents;
- the member list;
- to sieve a piece of numbers for primes (#549): the one thing a box does
  for another. It is built in, has a largest size, runs without root after
  everything else on the box, and one at a time. What comes back is how
  many primes the piece has, its first and last, and its largest gaps, and
  the box that asked holds that against the piece before it uses it.

What a person sees of this on the cluster page is limited by that person's
role on the box the data came from. Doing anything on another box (approving
a result, running a job, changing a setting) happens on that box's own
dashboard, signed in there.

The exceptions, each started by an Owner and recorded on both boxes: copying
an account (#430), sharing a secret, keeping a backup on another box (#433),
and the member list itself.

## 7. The name `pipeos.local` (#428)

- One member answers the name. Each box also answers its own name always.
- The holder is decided by join order among the boxes that are up. **The
  holder keeps the name until it goes down**; a box earlier in the order that
  comes back waits its turn.
- The holder says so to the other members every few
  seconds over the same link. When a member has not heard from the
  holder for a set time, the earliest box in the join order that is up takes
  the name and announces it on the network. Before a planned restart or an
  update, the holder hands the name on first (#432).
- If the network splits, each half ends up with a holder. Nothing is shared
  beyond the member list, so both halves keep working; when the network
  heals, the later holder gives the name up.
- A box that has not joined never answers `pipeos.local` while a cluster on
  the same network does.
- **The target is under one minute** from the holder going down to the name
  answering again from another box. How long a phone or laptop keeps the old
  address is outside the box's control and is to be measured with real
  devices; the timeouts are set from that measurement.

## 8. Signing in across boxes (#430)

- Accounts belong to a box. An Owner can copy a chosen account to chosen
  boxes in one action and remove it from all of them.
- Two Owners at most, per box.
- When the name moves, a person is talking to a different box. If their
  account was copied there, they sign in again; if not, the page says which
  box they were on and links to it by its own name.
- **Members sign each other for the name.** At join, an existing member's
  authority signs the new box's certificate for `pipeos.local`. A device that
  has trusted the cluster once then trusts whichever box holds the name, and
  the browser shows no warning when it moves. Each box's certificate for its
  own name stays signed by its own authority, and that authority's key never
  leaves the box.
- **The authority a device trusts is the cluster's**, made on the first box
  at setup. Its key is handed to each member at join, over the mutual-TLS
  link, and kept in that member's vault. Any member can then sign for a new
  one, and losing any box loses nothing. This key is the one secret members
  share, a stated exception to "only the member list is shared".
- **Removing a box replaces the cluster authority**, since the removed box
  still holds the old key. The remaining boxes make a new one and get new
  certificates for the name by themselves. Each person's device is asked to
  trust the new authority the next time it visits.
- **Replacing a box that died is a removal too** (#433), so it also
  replaces the authority, and every device is asked to trust again after an
  ordinary hardware failure. That cost is accepted knowingly (Sam,
  2026-12-11). The page that removes a box says so before the Owner
  confirms.

Built so far: the cluster's authority, handed over at join and replaced at a
removal. It is kept in `pipeosd`'s saved state until there is a vault (#439).
An Owner copies an account to every other box that answers, with one press
on the Users page, and takes the copies away with another. What crosses is
the password as a box keeps it, over the link between members, and a box
takes one only from a member. A copy is changed on the box it was made on
and copied again; an account that was made on a box is never changed by
another box. A box that had nobody on it has people from then on, and no
recovery code until an Owner there makes one.

Not built: choosing which boxes, saying on the sign-in page which box
somebody was on, copying again by itself after a password changes, and the
list of what a removed box still holds.

A copy is changed and taken away only by the box that made it. Another
member can add an account beside it, and no more: or a box that somebody
got hold of could make itself the Owner that stays when it is removed.

When a box is removed, the others forget the accounts that were copied from
it, and it forgets those that were copied to it. An Owner stays where there
would be none otherwise, as that box's own: a box with jobs and files on it
is never open to whoever comes first. Such a box is in use, so it joins
again by the short code (section 5), which is not built. A box that was
lost or stolen does not hear that it was removed, which is why a password
that was on it is changed.

For the moment of a copy the dashboard holds the password as it is kept.
That is the one time it does (`docs/core.md` section 8).

## 9. Versions and updates (#432)

- Boxes one version apart work together fully. The member list and the
  questions in section 6 carry a format number so that a box can tell.
- A cluster updates one box at a time, each only when the others are up and
  healthy. No box directs the order; each checks the member list before it
  goes, as in the current version.
- The verdict that keeps or rejects an update on a box is that box's own.

## 10. Size

Designed and tested for up to four boxes on one network, as the
current version is, and shown as a list. More may work and is not promised.

## 11. From the current version

| | |
|---|---|
| Carried (as behaviour; the code is rewritten in Rust, `docs/core.md` section 8) | No head box; one cluster per box; nothing copied by itself; services and files per box; a box's own certificate authority as its identity; mutual TLS between members; discovery on the local network; one update at a time. |
| Changed | One box answers `pipeos.local`, where every box did. A box's keys are not an administrator. The member list has an order and keeps removals. Joining uses a code, not a password. Clustering is in the core, not something added. |
| Dropped | Machine roles as part of the core (#214, later). Placing agents on other boxes. Toggling services on several boxes from one page. |

## 12. Decided (2026-12-10)

Sam accepted these for now; any of them can be overturned in review.

1. **Joining by code** (section 5). A short code shown on the new box and
   typed on a member. No QR code in the first release.
2. **Size** (section 10). Four boxes is the number promised.
3. **Merging the list** (section 4). A removal always wins, so a box removed
   by mistake has to be joined again.
4. **Left out of the first release** (section 11). Running a job on another
   box from one page, and switching a service on several boxes at once.

## 13. Decided (2026-12-11)

Sam, by answering questions.

1. **The takeover mechanism in section 7 is accepted**, with a target of
   under one minute, to be measured with real phones and laptops (#428).
2. **Members sign each other's certificate for `pipeos.local`** (section 8,
   #430). Not chosen: one trust file listing every member's authority, and a
   key for the name copied to every member.
3. **Cluster join trust (#359) is in the first release.**
4. **Clustering is built last** of the four parts of the first release:
   updates, then the core, then the first hour, then clustering.
5. **A cluster authority signs for the name** (section 8, #430). Made at
   first setup, its key held in every member's vault. Not chosen: the first
   box's own authority, and every member signing every other.
6. **A box whose TPM is off does not finish setup** (`docs/core.md` section
   8), so every member can hold that key sealed.
7. **Removing a box replaces the cluster authority** (section 8). Not
   chosen: asking the Owner whether the box was lost or only retired, and
   keeping the authority after telling the removed box to erase its copy.
8. **Two certificates per box**, Ed25519 and ML-DSA-87, both recorded in the
   member list (section 4). The key exchange between boxes is P-384 with
   ML-KEM-1024.

## 14. Decided (2026-12-17)

1. **One click** accepts every new box that waits, and comparing the six
   digits is optional (section 5). This replaces the typed code for new
   boxes; a box already in use still needs one.
2. **Keys, not certificates, between boxes** (section 3). This replaces
   "two certificates per box" in section 13.

## 15. Measuring a cluster (#549)

One sum says how well a cluster shares out plain computing, and it is the
same sum each time, so that two clusters can be held beside each other. It
says nothing about the network between the boxes or about their storage:
those get measurements of their own.

- **The work.** Find the record gaps between the primes below a hundred
  billion: each gap that is larger than every gap before it. The count of
  primes comes with it.
- **Twice.** First the box it was started on does it alone, then every box
  that is up does it together. The second time over the first is how many
  times faster the cluster is than one box.
- **In pieces.** The numbers are cut into 250 pieces, and a box takes the
  next when it has finished one. From a piece come its count, its first and
  last prime, and its largest gaps. A box that is lost loses its piece to
  another.
- **Joined by one box.** Which gaps are records of the whole is known only
  with the pieces in order, and a gap can lie across two pieces. The box it
  was started on does that. It is the part no other box can help with, and
  its time is given.
- **Checked.** The count and every record gap are held against the
  published ones (OEIS A006880, A002386, A005250). A result that is not
  right says so; it is never only a time.
- **After everything else.** It runs with the lowest priority, so a box
  with other work is slower at it, and the result says when the box it was
  started on had other work.

`pipeos measure` prints the result as one line, and the Cluster page shows
the same line. "A short try" and `pipeos measure short` do a tenth of the
numbers, to see that it works; their times are not for comparing.

The line names the version of the work. It is 0 until the limit is settled
on the boxes pipeOS is shipped on, so that one box takes about a minute;
results of version 0 are not compared. A change to the limit, the pieces or
the method is a new version.
