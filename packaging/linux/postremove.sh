#!/bin/sh
# After the deb or rpm is removed: systemd forgets the helper's service.
case "${1-}" in
  remove | purge | 0) ;;
  *) exit 0 ;;
esac
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload || true
fi
exit 0
