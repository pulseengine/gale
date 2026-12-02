*** Settings ***
Documentation     REQ-OS-MPU-001's kill-criterion on Renode: gust_two_tenant, one arm per
...               target. Tenant A (unprivileged) writes at tenant B's base. With regions
...               programmed by the verified switch_to_partition the write must fault
...               (CONTAINED); with feature no-regions it must land in B (ESCAPED).
...
...               This file RECORDS the run and decides nothing about the arm's verdict:
...               it reads the image's eight REPORT words by symbol and writes them to
...               two_tenant_${ARM}.record in TEST_UNDECLARED_OUTPUTS_DIR (Bazel's test.outputs;
...               `cargo xtask renode-two-tenant run` sets it too).
...               `cargo xtask renode-two-tenant check` compares that record against
...               two_tenant.expected. The one assertion here is liveness: a REPORT[0]
...               of zero means the image wrote no verdict at all, and the run is red.
Library           OperatingSystem
Resource          ${RENODEKEYWORDS}

*** Variables ***
${ARM}            unset
${RUN_FOR}        00:00:00.200

*** Test Cases ***
Two-tenant arm runs and its REPORT words are recorded
    Should Match Regexp       ${ARM}    ^(on|off)$    ARM must be on or off, got ${ARM}
    ${dir}=                   Get Environment Variable    TEST_UNDECLARED_OUTPUTS_DIR
    Execute Command           mach create "gust-two-tenant-${ARM}"
    Execute Command           machine LoadPlatformDescription @${REPL}
    Execute Command           sysbus LoadELF @${ELF}
    ${base}=                  Execute Command    sysbus GetSymbolAddress "REPORT"
    ${base}=                  Convert To Integer    ${base.strip()}
    Execute Command           emulation RunFor "${RUN_FOR}"
    ${record}=                Set Variable    \# gust_two_tenant Renode run record: raw REPORT words, no verdict\narm=${ARM}\n
    FOR    ${i}    IN RANGE    8
        ${addr}=              Evaluate    ${base} + 4 * ${i}
        ${w}=                 Execute Command    sysbus ReadDoubleWord ${addr}
        ${w}=                 Convert To Integer    ${w.strip()}
        ${hex}=               Evaluate    '0x%08X' % ${w}
        ${record}=            Set Variable    ${record}report${i}=${hex}\n
        IF    ${i} == 0
            Set Test Variable    ${VERDICT}    ${w}
        END
    END
    Create File               ${dir}/two_tenant_${ARM}.record    ${record}
    Log To Console            \n${record}
    Should Not Be Equal As Integers    ${VERDICT}    0    REPORT[0] is zero: the image wrote no verdict
