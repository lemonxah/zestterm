case $- in
*i*)
    if [ -z "$ZESTTERM_FALLBACK" ] && [ "${XDG_SESSION_TYPE:-tty}" = tty ] && [ "$(id -u)" != 0 ] && [ -x /usr/bin/zestterm-tty ]; then
        case $(tty) in
        /dev/tty6) ;;
        /dev/tty[0-9]*) /usr/bin/zestterm-tty && exit ;;
        esac
    fi
    ;;
esac
