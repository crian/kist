# kist completions for fish

complete -c kist -f

set -l kist_commands init clone alt encrypt decrypt perms meta hide bootstrap list enter doctor introspect help version
set -l git_commands status add commit diff push pull fetch log checkout switch merge rebase reset restore stash revert cherry-pick am config rm
set -l all_commands $kist_commands $git_commands

complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a init -d "Initialize a new bare dotfile repository"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a clone -d "Clone an existing dotfile repository into HOME"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a alt -d "Resolve ## alternate files and templates"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a encrypt -d "Encrypt secrets into the archive"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a decrypt -d "Decrypt the archive into HOME"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a perms -d "Enforce secure permissions on sensitive files"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a meta -d "Stage meta files directly to the repo root"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a hide -d "Apply sparse-checkout hide rules and restore meta"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a bootstrap -d "Run the bootstrap script"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a list -d "List tracked dotfiles"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a enter -d "Enter a subshell with GIT_DIR and GIT_WORK_TREE"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a doctor -d "Diagnose environment and dependencies"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a introspect -d "List commands or config keys"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a help -d "Show the help message"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a version -d "Show version information"

for cmd in status add commit diff push pull fetch log checkout switch merge rebase reset restore stash revert cherry-pick am config rm
    complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -a $cmd -d "Git passthrough"
end

complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -s h -l help -d "Show the help message"
complete -c kist -n "not __fish_seen_subcommand_from $all_commands" -s V -l version -d "Show version information"
complete -c kist -n "__fish_seen_subcommand_from init" -s f -l force -d "Reinitialize an existing repository"
complete -c kist -n "__fish_seen_subcommand_from clone" -s b -l branch -d "Check out a specific branch"
complete -c kist -n "__fish_seen_subcommand_from clone" -l bootstrap -d "Run the bootstrap script without asking"
complete -c kist -n "__fish_seen_subcommand_from clone" -l no-bootstrap -d "Never run the bootstrap script"
complete -c kist -n "__fish_seen_subcommand_from alt" -s n -l dry-run -d "Preview changes without writing anything"
complete -c kist -n "__fish_seen_subcommand_from decrypt" -s l -l list -d "List archive contents instead of extracting"
complete -c kist -n "__fish_seen_subcommand_from list" -s a -l all -d "List all tracked files regardless of the current directory"
complete -c kist -n "__fish_seen_subcommand_from introspect" -a "commands configs"

complete -c kist -n "__fish_seen_subcommand_from add diff checkout restore rm reset stash" -F
complete -c kist -n "__fish_seen_subcommand_from config" -a "local.class kist.hooks kist.auto-alt kist.auto-perms kist.cipher kist.age-recipient kist.age-identity kist.gpg-recipient"
