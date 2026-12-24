using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Management;
using Package = VendorSetup.Package;

internal static class LarpSetup {
    static readonly Package Agility = new Package("Microsoft Direct3D 12 Agility 1.620.2",
        "https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.620.2/microsoft.direct3d.d3d12.1.620.2.nupkg",
        "70489669c2bbeaf318b62d72b0ac3e753d521387bfc848c9763791c4e920bfcc",
        "D3D12/D3D12Core.dll|build/native/bin/x64/D3D12Core.dll|70a6d47d335b4a15180544c01a35b84474522a369dc582d85fe057313a3aeaa0",
        "D3D12/d3d12SDKLayers.dll|build/native/bin/x64/d3d12SDKLayers.dll|3140822f550003d322b0a0681e0c40af7364c561296a1d7eeb96b3258c9cd32d",
        "D3D12/D3D12StateObjectCompiler.dll|build/native/bin/x64/D3D12StateObjectCompiler.dll|9b5fdbbaa1bf2dba953a98fd1191c3e8517b197dbbff357d982b34aab307f959",
        "D3D12/LICENSE.txt|LICENSE.txt|c30b054818f141f016901bbb6260069bed3bdb0ee30bbad52f389258ec1a50af",
        "D3D12/LICENSE-CODE.txt|LICENSE-CODE.txt|903df5512f7d02609fed0c780a9b704f5a3eeB6E4D84EBE42A29845C81899A3C");
    const string FfxPrefix = "Samples/Upscalers/FidelityFX_FSR/dx12/x64/Release/";
    static string Ffx(string file,string hash) {return "fsr/"+file+"|"+FfxPrefix+file+"|"+hash;}
    static readonly Package Amd = new Package("AMD FidelityFX 2.3.0",
        "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/releases/download/v2.3.0/FidelityFX-Samples-v2.3.0-prebuilt.zip",
        "f90890b9323bb2f4f2404ac4cdc9395e8495ecdac6f7aa0bcdf1ad1848422273",
        Ffx("amd_fidelityfx_loader_dx12.dll","e2d85aa05a9bd9ed8b38935fdf5199372cca6f74c12015143bb6f945ee1608aa"),
        Ffx("amd_fidelityfx_upscaler_dx12.dll","d0dcccc74a43c44ba435b7a369b456e0970d8a4464e4bd683119b374f2c9fb46"),
        Ffx("amd_fidelityfx_framegeneration_dx12.dll","02297beedd285e822d3a64f314cf00faf378dcec0edc47ff0c4dd71b3a8c2f18"));
    const string AmdLicenseHash = "6757f2fec461238da6f84f83536ec195e8c036b1773a06f6f34301b9ed8c0963";
    static readonly Package AmdLicense = new Package("AMD FidelityFX licence",
        "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/60f4ea81909200d8542eca14dccb2628b763a9a3/Kits/FidelityFX/docs/license.md",
        AmdLicenseHash,"fsr/LICENSE.md||"+AmdLicenseHash);
    static readonly Package Ditto = new Package("DittoSR 0.7.0",
        "https://github.com/Vancete/DittoSR/releases/download/v0.7.0/DittoSR.zip",
        "78e07d159ec1d749b91b44e123ac07d86f0da9a9438654fd474c1c7632c79040",
        "dittosr/amd_fidelityfx_dx12.dll|DittoSR/build/amd_fidelityfx_dx12.dll|8e7c3ac29f5175d3b30025316d651d691d539afab7944995a34bbbfd52e141ca",
        "dittosr/LICENSE|DittoSR/LICENSE|a6a7168830418fff507658491b16c1627f716b0fa60c8c49b8f398fa63ca50a6",
        "dittosr/licenses/LICENSE-cortao.txt|DittoSR/licenses/LICENSE-cortao.txt|0b8896dc789dd6d0680a079f87530b517dd956c31f6ca213482db2aebc952233",
        "dittosr/licenses/LICENSE-snapdragon-gsr.txt|DittoSR/licenses/LICENSE-snapdragon-gsr.txt|c30f8c19552c7ea885ec7e985a6551380b9b2ce7f5fd27b4e29f6828352b79c9",
        "dittosr/licenses/ffx_api/LICENSE.txt|DittoSR/licenses/ffx_api/LICENSE.txt|c93d509cd69d50698796c9c3274247352736ef122a3197ace2010f0978e21aa6",
        "dittosr/licenses/optiscaler/LICENSE.txt|DittoSR/licenses/optiscaler/LICENSE.txt|bdfb94f7725352ea3f005e86246921f66feb262ef77aabc3c05ae71dcf5b949a");
    static readonly Package Sdl = new Package("SDL 3.4.22 controller support",
        "https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22-win32-x64.zip",
        "274a51d063f1e66dc4a529af80e52e5f9de382be3f045b84f0560d76b277f417",
        "sdl/SDL3.dll|SDL3.dll|6cffcf8abea2d0368ac7685e1e9bdf02a4f8d02bc33f623801f5898de70c9aa1",
        "sdl/LICENSE.txt|LICENSE.txt|1c040b8271b37e5076359f8fd54240e371114112924d2df81ef87c7d6a1dfdfd");

    // An automatic setting may use either adapter on a hybrid system. Leave the
    // final choice to larp; this probe only decides which components to prepare.
    internal static bool? NvidiaOnly() {
        try {
            using(var query=new ManagementObjectSearcher("SELECT PNPDeviceID FROM Win32_VideoController"))
            using(var results=query.Get()) {
                var adapters=results.Cast<ManagementBaseObject>().Select(x=>Convert.ToString(x["PNPDeviceID"]))
                    .Where(x=>x.StartsWith("PCI\\VEN_",StringComparison.OrdinalIgnoreCase)).ToArray();
                if(adapters.Length>0) {
                    int nvidia=adapters.Count(x=>x.StartsWith("PCI\\VEN_10DE",StringComparison.OrdinalIgnoreCase));
                    if(nvidia==adapters.Length)return true;
                    if(nvidia==0)return false;
                }
            }
        } catch(ManagementException) {} catch(System.Runtime.InteropServices.COMException) {} catch(UnauthorizedAccessException) {}
        return null;
    }
    internal static IEnumerable<Package> Plan(string upscaler,string frameGeneration,string generator,bool sdl,bool? nvidiaOnly) {
        bool fg=frameGeneration!="off"&&upscaler!="off";
        bool sr=upscaler=="dlss"||(upscaler==""&&nvidiaOnly!=false);
        bool dlssFg=fg&&(generator=="dlss"||(generator==""&&nvidiaOnly!=false));
        bool fsr=upscaler=="fsr"||(upscaler==""&&nvidiaOnly!=true);
        bool fsrFg=fg&&(generator=="fsr"||generator==""); // Native auto falls back to FSR if DLSS-G cannot initialise.
        yield return Agility;
        if(sr||dlssFg)yield return VendorSetup.Nvidia.Select("NVIDIA DLSS",
            row=>row[0]=="streamline/license.txt"||row[0]=="streamline/nvngx_dlss.license.txt"||
                ((sr||dlssFg)&&row[0]=="streamline/nvngx_dlss.dll")||(dlssFg&&row[0]=="streamline/nvngx_dlssg.dll"),
            name=>"dlss/"+Path.GetFileName(name));
        if(fsr||fsrFg) {
            yield return Amd.Select("AMD FidelityFX 2.3.0",row=>row[0].EndsWith("loader_dx12.dll")||
                (fsr&&row[0].EndsWith("upscaler_dx12.dll"))||(fsrFg&&row[0].EndsWith("framegeneration_dx12.dll")),name=>name);
            yield return AmdLicense;
        }
        if(upscaler=="dittosr"||(fg&&generator=="ditto"))yield return Ditto;
        if(fg&&generator=="ditto") {
            // Ditto forwards frame-generation contexts to AMD's provider. The
            // SDK 2.x loader must find its companion providers beside itself.
            yield return Amd.Select("DittoSR frame-generation provider",row=>true,name=>
                "dittosr/"+(name.EndsWith("loader_dx12.dll")?"amd_fidelityfx_dx12.orig.dll":Path.GetFileName(name)));
            yield return AmdLicense.Select("DittoSR AMD licence",row=>true,name=>"dittosr/LICENSE-AMD.md");
        }
        if(sdl)yield return Sdl;
    }

    internal static void ConfigureDitto(string root,string frameGeneration,string generator) {
        if(frameGeneration=="off"||generator!="ditto")return;
        string file=Path.Combine(root,"dittosr","dittosr.ini");
        string previous=File.Exists(file)?File.ReadAllText(file):"";
        string text=previous;
        foreach(var pair in new[]{"frame_gen=1","menu_key=0","reload_key=0","toggle_key=0"}) {
            int equals=pair.IndexOf('=');string key=pair.Substring(0,equals);
            var lines=text.Replace("\r\n","\n").Split('\n').ToList();
            int start=lines.FindIndex(line=>line.Trim().Equals("[dittosr]",StringComparison.OrdinalIgnoreCase));
            if(start<0){lines.Add("[dittosr]");start=lines.Count-1;}
            int end=start+1;while(end<lines.Count&&!lines[end].TrimStart().StartsWith("["))end++;
            int found=-1;
            for(int i=start+1;i<end;i++) {
                string line=lines[i].Trim();int at=line.IndexOf('=');
                if(at>=0&&line.Substring(0,at).Trim().Equals(key,StringComparison.OrdinalIgnoreCase)) {
                    if(found<0){lines[i]=pair;found=i;}else {lines.RemoveAt(i);i--;end--;}
                }
            }
            if(found<0)lines.Insert(end,pair);
            text=String.Join("\n",lines);
        }
        Directory.CreateDirectory(Path.GetDirectoryName(file));
        if(text!=previous)File.WriteAllText(file,text);
    }

    internal static void Test() {
        Func<string,string,string,bool,bool?,string[]> files=(up,fg,gen,sdl,gpu)=>
            Plan(up,fg,gen,sdl,gpu).SelectMany(p=>p.Files.Select(row=>row[0])).ToArray();
        var native=files("off","off","",false,true);
        var dlss=files("","off","",false,true);
        var amd=files("","2x","",false,false);
        var mixed=files("","off","",false,null);
        var ditto=files("dittosr","off","",true,true);
        var dittoDlss=files("dittosr","2x","dlss",false,true);
        if(!new[]{"dlss/nvngx_dlss.dll","dlss/nvngx_dlssg.dll","dittosr/amd_fidelityfx_dx12.dll"}.All(dittoDlss.Contains)||dittoDlss.Any(f=>f.StartsWith("fsr/")))throw new Exception("DittoSR upscaling with DLSS frame generation dependencies failed");
        var dittoFg=files("dittosr","2x","ditto",false,true);
        if(!new[]{"dittosr/amd_fidelityfx_dx12.orig.dll","dittosr/amd_fidelityfx_upscaler_dx12.dll","dittosr/amd_fidelityfx_framegeneration_dx12.dll","dittosr/LICENSE-AMD.md"}.All(dittoFg.Contains)||ditto.Any(f=>f.EndsWith(".orig.dll")))throw new Exception("DittoSR frame-generation provider selection failed");
        string scratch=Path.Combine(Path.GetTempPath(),"nightdrive-ditto-test-"+Guid.NewGuid().ToString("N"));
        try {
            Directory.CreateDirectory(Path.Combine(scratch,"dittosr"));
            string ini=Path.Combine(scratch,"dittosr","dittosr.ini");
            File.WriteAllText(ini,"[dittosr]\nsharpness=0.6\nframe_gen=0\nframe_gen=0\n[debug]\nenabled=0\n");
            ConfigureDitto(scratch,"2x","ditto");
            string configured=File.ReadAllText(ini);
            if(!configured.Contains("sharpness=0.6")||!configured.Contains("[debug]\nenabled=0")||configured.Split('\n').Count(line=>line=="frame_gen=1")!=1||!new[]{"menu_key=0","reload_key=0","toggle_key=0"}.All(configured.Contains))throw new Exception("DittoSR configuration failed");
            ConfigureDitto(scratch,"2x","ditto");
            if(File.ReadAllText(ini)!=configured)throw new Exception("DittoSR configuration is not idempotent");
            ConfigureDitto(scratch,"off","ditto");
            if(File.ReadAllText(ini)!=configured)throw new Exception("Disabled frame generation changed DittoSR configuration");
        } finally {if(Directory.Exists(scratch))Directory.Delete(scratch,true);}
        if(native.Any(f=>!f.StartsWith("D3D12/"))||!native.Contains("D3D12/D3D12Core.dll")||
            !dlss.Contains("dlss/nvngx_dlss.dll")||dlss.Any(f=>f.StartsWith("fsr/")||f.EndsWith("dlssg.dll"))||
            amd.Any(f=>f.StartsWith("dlss/"))||!amd.Contains("fsr/amd_fidelityfx_framegeneration_dx12.dll")||
            !mixed.Contains("dlss/nvngx_dlss.dll")||!mixed.Contains("fsr/amd_fidelityfx_upscaler_dx12.dll")||
            !ditto.Contains("sdl/SDL3.dll")||!ditto.Contains("dittosr/amd_fidelityfx_dx12.dll"))
            throw new Exception("Runtime dependency selection failed");
    }
}
