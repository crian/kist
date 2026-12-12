#compdef kist
# kist completions for zsh

_kist() {
  local -a commands

  commands=(
    'init:Initialize a new bare dotfile repository'
    'clone:Clone an existing dotfile repository into $HOME'
    'alt:Resolve ## alternate symlinks and templates'
    'encrypt:Encrypt the files listed in ~/.config/kist/encrypt'
    'decrypt:Decrypt the archive into $HOME'
    'perms:Enforce secure permissions on .ssh, .gnupg, and secrets'
    'meta:Stage ~/.config/kist/meta into the repository root'
    'hide:Apply sparse-checkout from the hide list'
    'bootstrap:Run ~/.config/kist/bootstrap'
    'list:List tracked dotfiles'
    'enter:Spawn a subshell with GIT_DIR and GIT_WORK_TREE set'
    'doctor:Show system info, paths, and external tools'
    'introspect:Print internal commands or config keys'
    'help:Show the help message'
    'version:Show version information'
    'status:Git passthrough'
    'add:Git passthrough'
    'commit:Git passthrough'
    'diff:Git passthrough'
    'push:Git passthrough'
    'pull:Git passthrough'
    'fetch:Git passthrough'
    'log:Git passthrough'
    'checkout:Git passthrough'
    'switch:Git passthrough'
    'merge:Git passthrough'
    'rebase:Git passthrough'
    'reset:Git passthrough'
    'restore:Git passthrough'
    'stash:Git passthrough'
    'revert:Git passthrough'
    'cherry-pick:Git passthrough'
    'am:Git passthrough'
    'config:Git passthrough'
    'rm:Git passthrough'
  )

  _arguments -C -s \
    '(-h --help)'{-h,--help}'[Show the help message]' \
    '(-V --version)'{-V,--version}'[Show version information]' \
    '1: :->command' \
    '*:: :->args'

  case $state in
    command)
      _describe -t commands 'kist command' commands
      ;;
    args)
      case $words[1] in
        init)
          _arguments '(-f --force)'{-f,--force}'[Reinitialize an existing repository]'
          ;;
        clone)
          _arguments \
            '(-b --branch)'{-b,--branch}'[Check out this branch]:branch' \
            '--bootstrap[Run the bootstrap script without asking]' \
            '--no-bootstrap[Never run the bootstrap script]' \
            '1:repository URL or path:_urls'
          ;;
        alt)
          _arguments '(-n --dry-run)'{-n,--dry-run}'[Preview changes without writing anything]'
          ;;
        decrypt)
          _arguments '(-l --list)'{-l,--list}'[List archive contents instead of extracting]'
          ;;
        list)
          _arguments '(-a --all)'{-a,--all}'[List all tracked files regardless of the current directory]'
          ;;
        introspect)
          _values 'category' commands configs
          ;;
        help)
          _describe -t commands 'kist command' commands
          ;;
        enter)
          _command_names -e
          ;;
        add|diff|checkout|restore|rm|reset|stash)
          _files
          ;;
        config)
          _arguments \
            '1:config key:(local.class kist.hooks kist.auto-alt kist.auto-perms kist.cipher kist.age-recipient kist.age-identity kist.gpg-recipient)' \
            '*:value'
          ;;
        *)
          _files
          ;;
      esac
      ;;
  esac
}

_kist "$@"
