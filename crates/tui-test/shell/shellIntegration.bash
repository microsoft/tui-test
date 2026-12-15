if [[ ${__su_loading_profile-} == "$$" ]]; then
    return
fi

if [[ ${TUI_TEST_BASH_INJECT-} == 1 ]]; then
    unset TUI_TEST_BASH_INJECT
    __su_loading_profile=$$
    if [ -r ~/.bashrc ]; then
        . ~/.bashrc
    fi
    if [ -r /etc/profile ]; then
        . /etc/profile
    fi
    if [ -r ~/.bash_profile ]; then
        . ~/.bash_profile
    elif [ -r ~/.bash_login ]; then
        . ~/.bash_login
    elif [ -r ~/.profile ]; then
        . ~/.profile
    fi
    unset __su_loading_profile
fi

__su_osc() { builtin printf '\033]133;%s\007' "$1"; }
__su_cwd() {
    # Iterate over UTF-8 bytes, not characters, when percent-encoding the URI.
    local LC_ALL=C p=$PWD encoded='' byte c hex i
    for ((i = 0; i < ${#p}; i++)); do
        c=${p:i:1}
        case "$c" in
            [a-zA-Z0-9/._~:-]) encoded+=$c ;;
            *)
                builtin printf -v byte '%d' "'$c"
                builtin printf -v hex '%%%02X' "$((byte & 255))"
                encoded+=$hex
                ;;
        esac
    done
    builtin printf '\033]7;file://%s%s\007' "${HOSTNAME:-}" "$encoded"
}

if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
    # PS0 runs before the submitted command, never before another PROMPT_COMMAND hook.
    __su_arm_preexec() {
        local marker=$'\033]133;C\007'
        [[ ${PS0-} == *"$marker"* ]] || PS0+=$marker
    }
else
    __su_arm_preexec() {
        # A DEBUG trap left installed across a pipeline destroys PIPESTATUS on Bash 3.2.
        trap 'if [[ -z ${COMP_LINE-} ]]; then trap - DEBUG; __su_osc C; fi' DEBUG
    }
fi

__su_command_done() {
    if [ -n "${__su_started-}" ]; then
        __su_osc "D;$1"
    fi
}

__su_precmd() {
    __su_cwd
    PS1='\[\e]133;A\a\]> \[\e]133;B\a\]'
    __su_started=1
    __su_arm_preexec
}

__su_install_prompt_hooks() {
    local done='__su_command_done "$?"' prompt=__su_precmd
    if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )) &&
        [[ $(builtin declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a"* ]]; then
        local -a hooks=()
        local hook
        for hook in "${PROMPT_COMMAND[@]}"; do
            [[ $hook == "$done" || $hook == "$prompt" ]] || hooks+=("$hook")
        done
        # Leave Ubuntu's empty slot zero available for legacy scalar assignments.
        if [[ ${hooks[0]-} == '' ]]; then
            PROMPT_COMMAND=('' "$done" "${hooks[@]:1}" "$prompt")
        else
            PROMPT_COMMAND=("$done" "${hooks[@]}" "$prompt")
        fi
    else
        # The substitution emits D before user output, retains the parent's
        # PIPESTATUS, and passes the original $? through to the user's hook.
        # Exported hooks must also work in child shells without our functions.
        local begin='builtin eval -- "$(s=$?; if builtin declare -F __su_command_done >/dev/null; then __su_command_done "$s" >&2; fi; exit "$s")"'
        local end='if builtin declare -F __su_precmd >/dev/null; then __su_precmd; fi'
        local user=${PROMPT_COMMAND-}
        [[ $user == "$begin"* && $user == *$'\n'"$end" ]] && return 0
        if [[ $user == *"$begin"* ]]; then
            user=${user/"$begin"/'builtin eval -- '}
            user=${user/"$end"/:}
        fi
        builtin printf -v user '%q' "$user"
        PROMPT_COMMAND="$begin$user"$'\n'"$end"
    fi
}
__su_install_prompt_hooks