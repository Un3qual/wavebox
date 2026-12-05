# Reconcile both USB libraries

Open **Import USB playlists…** and choose a stick containing Device
Library and OneLibrary. Choose a preferred format in the reconciliation
rows. Wavebox reviews every playlist and shows which audio needs a
local copy.

The review combines identical ordered playlists. A version found in
only one format is included. If versions at the same path differ, the
preferred version keeps the original name and the other versions get
unique names. Repeated entries within a playlist retain their order.
When new audio appears with conflicting preparation across the two
formats, the preferred copy supplies the preparation. Review the
reported analysis issues before you import.

Import the reviewed set to open the adoption preview for the same
stick. The usual adoption flow verifies a backup of the original
libraries and Contents before publishing. Booth history and other
original database fields can be recovered from the backup. Use
**Inspect USB…** to bring supported booth history into the catalog
before adoption.

The software test uses a generated HFS+ fixture with different
playlist orders in both formats. It verifies independent local audio
copies, checks that the original databases stay byte-identical until
publication, rejects a database change after the review, and reads back
matching playlists from both newly published libraries.
