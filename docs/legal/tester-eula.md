# Tester end-user licence (#73)

**Status: `tester-3`, approved by the owner on 2026-12-21, shown the whole of section 12 as it stands. The BuildMed captain wrote its wording, with corrections from review. The owner approved `tester-1` on 2026-12-19 and `tester-2` on 2026-12-21; `docs/decisions.md` has the history. Any change to the text between the markers needs the owner's approval and a new version.**

- **Version:** `tester-3` (`tester-2` with MedSim's crash reports added to section 12, whose last three sentences now cover both products). Setup stores the version a user accepted and shows the licence again only when this changes. Any change to the text between the markers below needs a new version and the owner's approval.
- **Covers:** BuildMed Hub and the pre-release builds testers install through it (the Hub Test App now, MedSim later). The full commercial terms wait for the owner's sales-model decision.
- **Why it exists:** every Windows build links Microsoft's static VC runtime under the Visual Studio Community 2026 licence. Its Distribution Requirements say we must "require distributors and external end users to agree to terms that protect the Distributable Code at least as much as these license terms" (`AGENTS.md`, "Licences"; `docs/decisions.md`, 2026-12-19). Section 5 does that; the table at the end maps it to Microsoft's terms.
- **In setup:** the NSIS setup shows it with an "I accept" button and stores the accepted version (`apps/hub/src-tauri/windows/nsis/README.md`, change 10).
- **Plain-text copy:** `apps/hub/src-tauri/windows/nsis/tester-eula.txt` is generated from the text between the markers by `python3 -I scripts/eula.py`, and `scripts/check.sh` fails if the two differ or if the text isn't the one approved for its version (`APPROVED` in `scripts/eula.py`). The text stays ASCII so the setup page shows it correctly.

<!-- eula:start -->
BUILDMED TESTER LICENCE AGREEMENT
Version tester-3

Please read this agreement before you install the software. By selecting "I accept", or by installing or using the software, you agree to it. If you don't agree, don't install or use the software.

1. WHO GRANTS THIS LICENCE

This agreement is between you and BuildMed ("BuildMed", "we"). It covers BuildMed Hub and any pre-release BuildMed software you install through it or receive from us for testing, including updates (together, the "software").

2. YOUR LICENCE

The software is licensed, not sold. We give you a limited, personal, non-exclusive, non-transferable and revocable licence to install and use the software on devices you own or control, only to test it and to give us feedback. We reserve all other rights.

3. WHAT YOU MAY NOT DO

Unless the law gives you more rights despite this limitation, you may not:
(a) share, publish, sell, rent, lease, lend or otherwise distribute the software or any part of it, or transfer this agreement to anyone else;
(b) reverse engineer, decompile or disassemble the software, or otherwise try to derive its source code, except to the extent the law expressly allows this despite this limitation, or a licence for an open-source component of the software requires it for that component;
(c) remove, hide, minimize, block or change any copyright, trademark or other notice in the software, including those of BuildMed, Microsoft and our other suppliers;
(d) work around any technical limitation in the software;
(e) use the software in any way that is against the law; or
(f) use BuildMed's or Microsoft's names, logos or trademarks.

4. THIRD-PARTY COMPONENTS

The software includes components from other people under their own licences, listed with their notices in the THIRD-PARTY-NOTICES.txt file installed with it. Those licences govern those components, and nothing in this agreement limits the rights they give you.

5. MICROSOFT CODE

The software includes runtime code from Microsoft Corporation ("Microsoft code"). Microsoft licenses it to BuildMed, not to you, and you may use it only as part of the software. Everything in section 3 applies to the Microsoft code. In particular, you may not reverse engineer, decompile or disassemble it, except to the extent the law expressly allows this despite this limitation; remove, minimize, block or modify any notice of Microsoft or its suppliers; distribute it separately from the software, or share, publish, rent or lease it; or use Microsoft's names, logos or trademarks, or suggest that the software comes from or is endorsed by Microsoft. You must comply with all export and sanctions laws that apply to the Microsoft code, and you may not make it available to any person or entity on a sanctions list. Microsoft and its suppliers give no warranty for the Microsoft code and are not liable to you for any damages related to it, to the fullest extent the law allows. Microsoft provides no support for it.

6. PRE-RELEASE SOFTWARE

The software is pre-release. It may be incomplete, contain errors, lose data or stop working, and we may change or withdraw it at any time. Back up anything important before you use it. Please keep what you learn from testing the software confidential until we publish it, apart from what is already public.

7. FEEDBACK

If you give us feedback, we may use it for any purpose without paying you or owing you anything.

8. NO WARRANTY

THE SOFTWARE IS PROVIDED "AS IS", WITH ALL FAULTS AND WITHOUT WARRANTY OF ANY KIND. YOU USE IT AT YOUR OWN RISK. TO THE FULLEST EXTENT THE LAW ALLOWS, WE EXCLUDE ALL EXPRESS AND IMPLIED WARRANTIES, GUARANTEES AND CONDITIONS, INCLUDING THOSE OF MERCHANTABILITY, SATISFACTORY QUALITY, FITNESS FOR A PARTICULAR PURPOSE AND NON-INFRINGEMENT.

9. LIMITATION OF LIABILITY

TO THE FULLEST EXTENT THE LAW ALLOWS, NEITHER BUILDMED NOR ITS SUPPLIERS (INCLUDING MICROSOFT) ARE LIABLE FOR ANY INDIRECT, INCIDENTAL, SPECIAL, CONSEQUENTIAL OR PUNITIVE DAMAGES, OR FOR LOST PROFITS, DATA OR GOODWILL, ARISING FROM THE SOFTWARE OR THIS AGREEMENT, EVEN IF WE KNEW THEY WERE POSSIBLE. OUR TOTAL LIABILITY FOR ALL CLAIMS IS LIMITED TO DIRECT DAMAGES OF USD 5. Nothing in this agreement limits liability that the law does not allow to be limited, such as for death or personal injury caused by negligence, or for fraud.

10. ENDING THIS AGREEMENT

This licence ends automatically if you break this agreement. We may also end it at any time by telling you, for example by email, in BuildMed Hub or on our website. You may end it at any time by uninstalling the software. When it ends, you must stop using the software and uninstall it. Sections 3, 5 to 9, 11 and 13 continue after it ends.

11. YOUR RIGHTS UNDER THE LAW

You may have rights as a consumer under the laws of where you live that this agreement can't change. It doesn't change them.

12. CRASH REPORTS

When BuildMed Hub crashes or runs into a problem, it may automatically send us a report through our error-tracking provider, Sentry. A report may include when the problem happened and where in our code, technical details of the running program, the version of BuildMed Hub, your operating system and its version, your processor type, a random ID that changes each time BuildMed Hub starts, and short fixed notes about what BuildMed Hub was doing just before, such as "tester key saved". Reports don't include your name, your user name, your computer's name, your tester key, your files or where they are stored, or anything you type.

When MedSim crashes, it may send us a report through Sentry when you next start it or later. A report may include the kind of crash and where in MedSim it happened, the version of MedSim that crashed, when the report was sent, your Windows version, the type of build that sends the report, random IDs made for that report, and other technical details of the running program, such as the program files that come with MedSim and the reporting software built into it. If part of the crash happened in software that isn't part of MedSim, the report may show that it did, but not which software. Reports don't include your name, your user name, your computer's name, your tester key, your files or where they are stored, the contents of your computer's memory, or anything you type. You can turn MedSim's crash reports off in its Settings. MedSim saves your choice with your other settings for your Windows account on that PC. A report already being sent when you turn them off may still reach us.

We use these reports only to find and fix problems. Sending a report shows Sentry your IP address, as any internet connection does. We have set Sentry not to store it or a location worked out from it.

13. GENERAL

If any part of it can't be enforced, the rest still applies. This is the whole agreement between you and us about the software, and it replaces any earlier one. We may offer a new version of it with an update; the update asks you to accept it before installing.

Questions about this agreement: https://github.com/BuildMed/hub/issues
<!-- eula:end -->

## How section 5 matches Microsoft's terms

The Visual Studio Community 2026 licence terms ("Last Updated: October 1, 2025", from [the licence page](https://visualstudio.microsoft.com/license-terms/vs2026-ga-community/)) protect Microsoft's software with these duties. The end-user duty in "Distribution Requirements" carries each one that can bind an end user.

| Microsoft's term (quoted) | Where the tester licence carries it |
|---|---|
| "The software is licensed, not sold. ... Microsoft reserves all other rights." | 2, 5 (Microsoft licenses it to BuildMed, not to you) |
| "work around any technical limitations in the software;" | 3(d), applied to Microsoft code by 5 |
| "reverse engineer, decompile, or disassemble the software, or otherwise attempt to derive the source code for the software, except and to the extent required by third party licensing terms governing use of certain open-source components ..." | 3(b), 5 |
| "remove, minimize, block or modify any notices of Microsoft or its suppliers in the software;" | 3(c), 5 |
| "use the software in any way that is against the law;" | 3(e) |
| "share, publish, rent or lease the software;" and "provide the software as a stand-alone offering ... or transfer the software or these license terms to any third party." | 3(a), 5 (no separate distribution) |
| Distribution Restrictions: "use Microsoft's trademarks in your applications' names or in a way that suggests your applications come from or are endorsed by Microsoft" | 3(f), 5 |
| "Compliance with Trade Laws": no making "Microsoft Items" available to anyone "designated on any export or sanctions restriction lists" | 5 |
| "Disclaimer of Warranty" ("licensed 'as-is'") and "Limitation on Damages" | 5, 8, 9 (Microsoft named as a supplier) |
| "Support. Because the software is 'as is', we may not provide support services for it." | 5 |

Duties that stay with BuildMed and aren't passed to testers: adding significant primary functionality, indemnifying Microsoft, not shipping Unreleased Components or Insiders Channel builds, and not putting Distributable Code under an Excluded License (`AGENTS.md`, "Licences").
