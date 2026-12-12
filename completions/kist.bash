# kist completions for bash

_kist_completions() {
    local cur commands
    COMPREPLY=()
    cur="${COMP_WORDS[COMP_CWORD]}"

    commands="init clone alt encrypt decrypt perms meta hide bootstrap list enter doctor introspect help version status add commit diff push pull fetch log checkout switch merge rebase reset restore stash revert cherry-pick am config rm"

    if [[ ${COMP_CWORD} -eq 1 ]]; then
        COMPREPLY=( $(compgen -W "${commands}" -- "${cur}") )
        return 0
    fi

    case "${COMP_WORDS[1]}" in
        init)
            COMPREPLY=( $(compgen -W "-f --force" -- "${cur}") )
            ;;
        clone)
            COMPREPLY=( $(compgen -W "-b --branch --bootstrap --no-bootstrap" -- "${cur}") )
            ;;
        alt)
            COMPREPLY=( $(compgen -W "-n --dry-run" -- "${cur}") )
            ;;
        decrypt)
            COMPREPLY=( $(compgen -W "-l --list" -- "${cur}") )
            ;;
        list)
            COMPREPLY=( $(compgen -W "-a --all" -- "${cur}") )
            ;;
        introspect)
            COMPREPLY=( $(compgen -W "commands configs" -- "${cur}") )
            ;;
        config)
            if [[ ${COMP_CWORD} -eq 2 ]]; then
                COMPREPLY=( $(compgen -W "local.class kist.hooks kist.auto-alt kist.auto-perms kist.cipher kist.age-recipient kist.age-identity kist.gpg-recipient" -- "${cur}") )
            fi
            ;;
        help)
            COMPREPLY=( $(compgen -W "${commands}" -- "${cur}") )
            ;;
        add|diff|checkout|restore|rm|reset|stash)
            COMPREPLY=( $(compgen -f -- "${cur}") )
            ;;
    esac
}

complete -F _kist_completions kist
