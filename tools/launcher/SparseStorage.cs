using System;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

internal static class SparseStorage {
    const uint Share=7, OpenExisting=3, BackupSemantics=0x02000000;
    const uint StorageQueryProperty=0x002D1400, BusNvme=17, SupportsSparse=0x40;

    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern SafeFileHandle CreateFile(string path,uint access,uint share,IntPtr security,uint disposition,uint flags,IntPtr template);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    static extern uint GetFinalPathNameByHandle(SafeFileHandle handle,StringBuilder path,uint size,uint flags);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    [return:MarshalAs(UnmanagedType.Bool)]
    static extern bool GetVolumePathName(string path,StringBuilder root,uint size);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    [return:MarshalAs(UnmanagedType.Bool)]
    static extern bool GetVolumeNameForVolumeMountPoint(string root,StringBuilder name,uint size);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
    [return:MarshalAs(UnmanagedType.Bool)]
    static extern bool GetVolumeInformation(string root,IntPtr label,uint labelSize,IntPtr serial,IntPtr maxName,out uint flags,IntPtr fileSystem,uint fsSize);
    [DllImport("kernel32.dll",SetLastError=true)]
    [return:MarshalAs(UnmanagedType.Bool)]
    static extern bool DeviceIoControl(SafeFileHandle device,uint code,byte[] input,uint inputSize,[Out] byte[] output,uint outputSize,out uint returned,IntPtr overlapped);

    static SafeFileHandle Open(string path,uint flags){return CreateFile(path,0,Share,IntPtr.Zero,OpenExisting,flags,IntPtr.Zero);}
    static string FinalPath(string path,uint flags){
        using(var handle=Open(path,BackupSemantics)){
            var full=new StringBuilder(32768);
            uint size=handle.IsInvalid?0:GetFinalPathNameByHandle(handle,full,(uint)full.Capacity,flags);
            if(size==0||size>=full.Capacity)throw new IOException("Windows could not resolve the folder: "+path,new Win32Exception());
            return full.ToString().TrimEnd('\\');
        }
    }
    static string VolumeRoot(string path){
        var root=new StringBuilder(32768);
        if(!GetVolumePathName(FinalPath(path,0)+"\\",root,(uint)root.Capacity))throw new IOException("Windows could not identify the storage volume.",new Win32Exception());
        return root.ToString();
    }
    static string VolumeName(string root){
        var name=new StringBuilder(64);
        if(!GetVolumeNameForVolumeMountPoint(root,name,(uint)name.Capacity))throw new IOException("Windows could not identify a local storage volume.",new Win32Exception());
        return name.ToString();
    }
    internal static bool IsNvmeDescriptor(byte[] descriptor,uint bytes){
        return bytes>=32 && descriptor.Length>=32 && BitConverter.ToUInt32(descriptor,28)==BusNvme;
    }
    static bool IsNvme(string volume){
        using(var handle=Open(volume.TrimEnd('\\'),0)){
            // STORAGE_PROPERTY_QUERY: StorageDeviceProperty, PropertyStandardQuery.
            var request=new byte[12]; var output=new byte[1024]; uint bytes;
            return !handle.IsInvalid&&DeviceIoControl(handle,StorageQueryProperty,request,(uint)request.Length,output,(uint)output.Length,out bytes,IntPtr.Zero)&&IsNvmeDescriptor(output,bytes);
        }
    }
    static bool Below(string path,string parent){
        return path.Equals(parent,StringComparison.OrdinalIgnoreCase)||path.StartsWith(parent+"\\",StringComparison.OrdinalIgnoreCase);
    }
    internal static string TryDefault(string game){
        try {
            string root=VolumeRoot(game), volume=VolumeName(root);
            if(!IsNvme(volume))return null;
            // Prefer the user's folder when it is already on this volume, otherwise use its root.
            string local=Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            foreach(var parent in new[]{local,root}){
                try {
                    if(!String.Equals(VolumeName(VolumeRoot(parent)),volume,StringComparison.OrdinalIgnoreCase))continue;
                    var folder=Path.Combine(parent,"Victory Launcher","Sparse Memory");
                    if(Below(Path.GetFullPath(folder).TrimEnd('\\'),Path.GetFullPath(game).TrimEnd('\\')))continue;
                    Validate(folder,game,volume);
                    return folder;
                } catch(IOException){} catch(UnauthorizedAccessException){}
            }
        } catch(IOException){} catch(UnauthorizedAccessException){} catch(ArgumentException){}
        return null;
    }
    internal static void Validate(string folder,string game){Validate(folder,game,null);}
    static void Validate(string folder,string game,string expectedVolume){
        // Resolve the nearest existing ancestor before creating anything, including through junctions.
        var full=Path.GetFullPath(folder); string ancestor=full;
        while(!Directory.Exists(ancestor)){
            ancestor=Path.GetDirectoryName(ancestor);
            if(String.IsNullOrEmpty(ancestor))throw new IOException("Choose a folder on an available local drive.");
        }
        var actual=FinalPath(ancestor,1)+full.Substring(ancestor.TrimEnd('\\').Length).TrimEnd('\\');
        if(Below(actual,FinalPath(game,1)))throw new IOException("Choose a sparse memory folder outside the game installation.");
        var volume=VolumeName(VolumeRoot(ancestor)); uint flags;
        if((expectedVolume!=null&&!volume.Equals(expectedVolume,StringComparison.OrdinalIgnoreCase))||
           !GetVolumeInformation(volume,IntPtr.Zero,0,IntPtr.Zero,IntPtr.Zero,out flags,IntPtr.Zero,0)||(flags&SupportsSparse)==0)
            throw new IOException("Choose a local drive that supports sparse files.");
        Directory.CreateDirectory(full);
        using(var probe=new FileStream(Path.Combine(full,".victory-write-"+Guid.NewGuid().ToString("N")),FileMode.CreateNew,FileAccess.Write,FileShare.None,1,FileOptions.DeleteOnClose)){}
    }
}
