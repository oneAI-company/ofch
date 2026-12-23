# Third-party software

The Linux version of the `ofch` CLI contains an unmodified copy of [Bubblewrap](https://github.com/containers/bubblewrap), which it unpacks and runs as a separate program. Bubblewrap is licensed under the GNU Library General Public License, version 2 or later. Its source code and licence are attached to every [release](https://github.com/oneAI-company/ofch/releases). `scripts/build-bwrap.sh` shows how we build it, and with `OFCH_BWRAP` you can build `ofch` with your own version.
