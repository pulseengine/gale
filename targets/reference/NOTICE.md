# Sources and licences of the tables in this folder

The first line of each table names its source and commit. This file adds the copyright
notices and licences of those sources. The licence texts are in `licenses/`, unchanged;
the Apache License 2.0 is `LICENSE` at the top of this repository.

## rt1176.peripherals.tsv

From `MIMXRT1176/MIMXRT1176_cm7.xml` in nxp-mcuxpresso/mcux-soc-svd, commit
07e9a66cb56a1057d384731104be07f95aa984ab. The file states:

    Copyright 2016-2026 NXP
    SPDX-License-Identifier: BSD-3-Clause

Licence text: `licenses/NXP-COPYING-BSD-3`.

## rt1176.board.tsv

From four files of PX4/PX4-Autopilot, commit 1d85a376f94a7b3ea64b5a6cbde1ac97e546fa32.
The repository is under the BSD 3-Clause License: `licenses/PX4-LICENSE`. The notices at
the top of the four files, one of them under the Apache License 2.0, are in
`licenses/PX4-fmu-v6xrt-file-headers`.

## rt1176.dts.tsv and the stm32*.board.tsv tables

From device tree files of the Zephyr Project, as in pulseengine/zephyr, commit
9550d256a582f4a19bc5bee650310b29a606c64b. All nine state
`SPDX-License-Identifier: Apache-2.0`. Changed here: only names, addresses and pins are
kept, as a table.

| Table | File | Copyright line |
|---|---|---|
| rt1176.dts.tsv | dts/arm/nxp/imxrt/nxp_rt11xx.dtsi | Copyright 2021,2023-2025 NXP |
| rt1176.dts.tsv | dts/arm/nxp/imxrt/nxp_rt11xx_cm7.dtsi | Copyright 2021-2023 NXP |
| rt1176.dts.tsv | dts/arm/nxp/imxrt/nxp_rt1170.dtsi | Copyright 2024 NXP |
| rt1176.dts.tsv | dts/arm/nxp/imxrt/nxp_rt1170_cm7.dtsi | Copyright 2025 NXP |
| stm32f100.board.tsv | boards/st/stm32vl_disco/stm32vl_disco.dts | Copyright (c) 2020 Jonas Eriksson, Up to Code AB |
| stm32g031.board.tsv | boards/st/nucleo_g031k8/nucleo_g031k8.dts | Copyright (c) 2022 Joylab AG <team@joylab.ch> |
| stm32g474.board.tsv | boards/st/nucleo_g474re/nucleo_g474re.dts | Copyright (c) 2019 STMicroelectronics. |
| stm32wb55.board.tsv | boards/st/nucleo_wb55rg/nucleo_wb55rg.dts | Copyright (c) 2019 Linaro Limited |
| stm32wl55.board.tsv | boards/st/nucleo_wl55jc/nucleo_wl55jc.dts | Copyright (c) 2020-2024 STMicroelectronics |
